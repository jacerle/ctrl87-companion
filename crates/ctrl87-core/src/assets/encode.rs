//! PNG, APNG, and animated GIF encoders for rasterized RGB frames.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use crate::{Error, Result};

/// A rasterized 24-bit RGB image (`width * height * 3` bytes, row-major).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Tightly packed RGB bytes (`width * height * 3`).
    pub rgb: Vec<u8>,
}

impl RasterImage {
    /// Creates an image filled with `fill`.
    #[must_use]
    pub fn filled(width: u32, height: u32, fill: [u8; 3]) -> Self {
        let pixels = (width as usize) * (height as usize);
        let mut rgb = Vec::with_capacity(pixels * 3);
        for _ in 0..pixels {
            rgb.extend_from_slice(&fill);
        }
        Self { width, height, rgb }
    }

    /// Sets pixel `(x, y)` to `colour`.
    pub fn set(&mut self, x: u32, y: u32, colour: [u8; 3]) {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 3;
        self.rgb[idx..idx + 3].copy_from_slice(&colour);
    }

    /// Reads pixel `(x, y)`.
    #[must_use]
    pub fn get(&self, x: u32, y: u32) -> [u8; 3] {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 3;
        [self.rgb[idx], self.rgb[idx + 1], self.rgb[idx + 2]]
    }
}

/// Encodes one frame as a PNG, or multiple frames as an infinitely looping APNG (`delays_ms` per frame).
///
/// Uses filter 0 (None) and RGB8 (colour type 2), matching `tools/c87-display-images.py`.
pub fn encode_png(frames: &[&RasterImage], delays_ms: Option<&[u16]>) -> Result<Vec<u8>> {
    let Some(first) = frames.first() else {
        return Err(Error::Asset("cannot encode PNG with zero frames".into()));
    };
    let (w, h) = (first.width, first.height);
    if frames.len() > 1 {
        let Some(delays) = delays_ms else {
            return Err(Error::Asset("APNG requires per-frame delays".into()));
        };
        if delays.len() != frames.len() {
            return Err(Error::Asset("APNG frame count and delay count differ".into()));
        }
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    write_chunk(&mut out, *b"IHDR", &ihdr);

    if frames.len() == 1 {
        let idat = compress_scanlines(first)?;
        write_chunk(&mut out, *b"IDAT", &idat);
    } else {
        let delays = delays_ms.expect("checked above");
        let n_frames = u32::try_from(frames.len()).map_err(|_| Error::Asset("too many APNG frames".into()))?;
        let mut actl = Vec::with_capacity(8);
        actl.extend_from_slice(&n_frames.to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes()); // loop forever
        write_chunk(&mut out, *b"acTL", &actl);

        let mut seq: u32 = 0;
        for (i, frame) in frames.iter().enumerate() {
            let mut fctl = Vec::with_capacity(26);
            fctl.extend_from_slice(&seq.to_be_bytes());
            fctl.extend_from_slice(&w.to_be_bytes());
            fctl.extend_from_slice(&h.to_be_bytes());
            fctl.extend_from_slice(&0u32.to_be_bytes()); // x_offset
            fctl.extend_from_slice(&0u32.to_be_bytes()); // y_offset
            fctl.extend_from_slice(&delays[i].to_be_bytes());
            fctl.extend_from_slice(&1000u16.to_be_bytes()); // denominator: ms
            fctl.push(0); // dispose_op = none
            fctl.push(0); // blend_op = source
            write_chunk(&mut out, *b"fcTL", &fctl);
            seq += 1;

            let data = compress_scanlines(frame)?;
            if i == 0 {
                write_chunk(&mut out, *b"IDAT", &data);
            } else {
                let mut fdat = Vec::with_capacity(4 + data.len());
                fdat.extend_from_slice(&seq.to_be_bytes());
                fdat.extend_from_slice(&data);
                write_chunk(&mut out, *b"fdAT", &fdat);
                seq += 1;
            }
        }
    }

    write_chunk(&mut out, *b"IEND", &[]);
    Ok(out)
}

/// Encodes one or more RGB frames as an infinitely looping animated GIF.
pub fn encode_gif(frames: &[&RasterImage], delays_ms: &[u16]) -> Result<Vec<u8>> {
    let Some(first) = frames.first() else {
        return Err(Error::Asset("cannot encode GIF with zero frames".into()));
    };
    if frames.len() != delays_ms.len() {
        return Err(Error::Asset("GIF frame count and delay count differ".into()));
    }
    let width = u16::try_from(first.width).map_err(|_| Error::Asset("GIF width exceeds u16".into()))?;
    let height = u16::try_from(first.height).map_err(|_| Error::Asset("GIF height exceeds u16".into()))?;

    let mut out = Vec::new();
    {
        let mut encoder = gif::Encoder::new(&mut out, width, height, &[])
            .map_err(|e| Error::Asset(format!("GIF encoder init: {e}")))?;
        encoder.set_repeat(gif::Repeat::Infinite).map_err(|e| Error::Asset(format!("GIF repeat: {e}")))?;
        for (frame, &delay_ms) in frames.iter().zip(delays_ms) {
            let mut gif_frame = gif::Frame::from_rgb_speed(width, height, &frame.rgb, 10);
            // GIF delays are in centiseconds (10 ms units). Round to nearest, minimum 1 (10 ms).
            gif_frame.delay = (delay_ms.saturating_add(5) / 10).max(1);
            encoder.write_frame(&gif_frame).map_err(|e| Error::Asset(format!("GIF frame write: {e}")))?;
        }
    }
    Ok(out)
}

fn write_chunk(out: &mut Vec<u8>, kind: [u8; 4], body: &[u8]) {
    let len = u32::try_from(body.len()).expect("PNG chunk fits in u32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(body);
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&kind);
    hasher.update(body);
    out.extend_from_slice(&hasher.finalize().to_be_bytes());
}

fn compress_scanlines(img: &RasterImage) -> Result<Vec<u8>> {
    let row_bytes = (img.width as usize) * 3;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    for row in img.rgb.chunks_exact(row_bytes) {
        enc.write_all(&[0]).map_err(|e| Error::Asset(format!("PNG zlib: {e}")))?;
        enc.write_all(row).map_err(|e| Error::Asset(format!("PNG zlib: {e}")))?;
    }
    enc.finish().map_err(|e| Error::Asset(format!("PNG zlib finish: {e}")))
}
