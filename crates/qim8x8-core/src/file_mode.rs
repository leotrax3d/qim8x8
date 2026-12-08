//! Mode A (`file`): lossless LSB embedding into R/G/B, output as PNG.

use crate::container::{self, HEADER_LEN, Mode};
use crate::crypto::{self, KeyedRng, PermIter};
use crate::error::{Error, Result};
use image::{ImageFormat, RgbaImage};
use std::io::Cursor;

const STREAM_FILE: u64 = 1;

fn positions(perm_key: &[u8; 32], img: &RgbaImage) -> PermIter {
    let n = img.width() as usize * img.height() as usize * 3;
    PermIter::new(KeyedRng::new(perm_key, STREAM_FILE), n)
}

/// Map a channel slot (pixel*3 + c) to its byte index in the RGBA buffer.
fn byte_index(slot: usize) -> usize {
    (slot / 3) * 4 + slot % 3
}

/// Number of embeddable bits.
pub fn capacity_bits(width: u32, height: u32) -> usize {
    width as usize * height as usize * 3
}

/// Maximum plaintext bytes (before compression) that fit.
pub fn capacity_bytes(width: u32, height: u32) -> usize {
    (capacity_bits(width, height) / 8).saturating_sub(container::OVERHEAD)
}

pub fn encode_png(img: &RgbaImage, keep_alpha: bool) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    if keep_alpha {
        img.write_to(&mut out, ImageFormat::Png)?;
    } else {
        image::DynamicImage::ImageRgba8(img.clone())
            .to_rgb8()
            .write_to(&mut out, ImageFormat::Png)?;
    }
    Ok(out.into_inner())
}

/// Embed `message` into the image and return PNG bytes.
pub fn embed(image_bytes: &[u8], message: &str, password: &[u8]) -> Result<Vec<u8>> {
    let dynimg = image::load_from_memory(image_bytes)?;
    let keep_alpha = dynimg.color().has_alpha();
    let mut img = dynimg.to_rgba8();
    let data = container::seal(message, password, Mode::File)?;
    let available = capacity_bits(img.width(), img.height());
    if data.len() * 8 > available {
        return Err(Error::TooLarge {
            needed: data.len() * 8,
            available,
        });
    }
    let perm_key = crypto::derive_perm_key(password)?;
    let mut pos = positions(&perm_key, &img);
    let buf: &mut [u8] = &mut img;
    for byte in &data {
        for k in (0..8).rev() {
            let bit = (byte >> k) & 1;
            let idx = byte_index(pos.next().ok_or(Error::ImageTooSmall("capacity"))?);
            buf[idx] = (buf[idx] & !1) | bit;
        }
    }
    encode_png(&img, keep_alpha)
}

fn read_bytes(buf: &[u8], pos: &mut PermIter, out: &mut Vec<u8>, count: usize) -> Result<()> {
    for _ in 0..count {
        let mut b = 0u8;
        for _ in 0..8 {
            let idx = byte_index(pos.next().ok_or(Error::NoMessage)?);
            b = (b << 1) | (buf[idx] & 1);
        }
        out.push(b);
    }
    Ok(())
}

/// Extract with an already derived permutation key.
pub fn extract_with_key(img: &RgbaImage, perm_key: &[u8; 32], password: &[u8]) -> Result<String> {
    let mut pos = positions(perm_key, img);
    let buf: &[u8] = img;
    let mut data = Vec::new();
    read_bytes(buf, &mut pos, &mut data, HEADER_LEN)?;
    let h = container::parse_header(&data).map_err(|_| Error::NoMessage)?;
    if h.mode != Mode::File || h.total_len() * 8 > capacity_bits(img.width(), img.height()) {
        return Err(Error::NoMessage);
    }
    read_bytes(buf, &mut pos, &mut data, h.ct_len)?;
    container::open(&data, password)
}

pub fn extract(image_bytes: &[u8], password: &[u8]) -> Result<String> {
    let img = image::load_from_memory(image_bytes)?.to_rgba8();
    let perm_key = crypto::derive_perm_key(password)?;
    extract_with_key(&img, &perm_key, password)
}
