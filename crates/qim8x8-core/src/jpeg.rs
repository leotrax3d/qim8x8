//! JPEG helpers: encode/decode with the `image` crate, quantisation table parsing
//! and quality estimation.

use crate::error::{Error, Result};
use image::codecs::jpeg::JpegEncoder;
use image::{ImageFormat, RgbImage};

pub fn encode(img: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100)).encode_image(img)?;
    Ok(out)
}

pub fn decode(bytes: &[u8]) -> Result<RgbImage> {
    Ok(image::load_from_memory_with_format(bytes, ImageFormat::Jpeg)?.to_rgb8())
}

/// Encode at `quality` and decode again.
pub fn recompress(img: &RgbImage, quality: u8) -> Result<RgbImage> {
    decode(&encode(img, quality)?)
}

pub fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8])
}

/// A quantisation table in zig-zag order, as stored in the DQT segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuantTable {
    pub id: u8,
    pub values: [u16; 64],
}

/// Parse all DQT segments of a JPEG file (stops at the start of scan).
pub fn quant_tables(bytes: &[u8]) -> Result<Vec<QuantTable>> {
    let bad = || Error::Image("malformed JPEG markers".into());
    if !is_jpeg(bytes) {
        return Err(Error::Image("not a JPEG file".into()));
    }
    let mut tables = Vec::new();
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            return Err(bad());
        }
        let marker = bytes[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if len < 2 || i + 2 + len > bytes.len() {
            return Err(bad());
        }
        if marker == 0xDB {
            let seg = &bytes[i + 4..i + 2 + len];
            let mut p = 0;
            while p < seg.len() {
                let pq = seg[p] >> 4;
                let id = seg[p] & 0x0F;
                p += 1;
                let mut values = [0u16; 64];
                for v in values.iter_mut() {
                    if pq == 0 {
                        *v = *seg.get(p).ok_or_else(bad)? as u16;
                        p += 1;
                    } else {
                        let hi = *seg.get(p).ok_or_else(bad)?;
                        let lo = *seg.get(p + 1).ok_or_else(bad)?;
                        *v = u16::from_be_bytes([hi, lo]);
                        p += 2;
                    }
                }
                tables.push(QuantTable { id, values });
            }
        }
        i += 2 + len;
    }
    Ok(tables)
}

/// Standard (Annex K) luminance table in zig-zag order.
const STD_LUMA_ZZ: [u16; 64] = [
    16, 11, 12, 14, 12, 10, 16, 14, 13, 14, 18, 17, 16, 19, 24, 40, 26, 24, 22, 22, 24, 49, 35, 37,
    29, 40, 58, 51, 61, 60, 57, 51, 56, 55, 64, 72, 92, 78, 64, 68, 87, 69, 55, 56, 80, 109, 81,
    87, 95, 98, 103, 104, 103, 62, 77, 113, 121, 112, 100, 120, 92, 101, 103, 99,
];

/// IJG-style scaled luminance table for a quality setting.
pub fn ijg_luma_table(quality: u8) -> [u16; 64] {
    let q = quality.clamp(1, 100) as u32;
    let scale = if q < 50 { 5000 / q } else { 200 - 2 * q };
    let mut t = [0u16; 64];
    for (o, &s) in t.iter_mut().zip(STD_LUMA_ZZ.iter()) {
        *o = ((s as u32 * scale + 50) / 100).clamp(1, 255) as u16;
    }
    t
}

/// Estimate the IJG quality whose luminance table is closest to `table`.
pub fn estimate_quality(table: &QuantTable) -> u8 {
    (1..=100u8)
        .min_by_key(|&q| {
            ijg_luma_table(q)
                .iter()
                .zip(table.values.iter())
                .map(|(&a, &b)| (a as i64 - b as i64).unsigned_abs())
                .sum::<u64>()
        })
        .unwrap_or(75)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_own_tables() {
        let img = RgbImage::from_pixel(16, 16, image::Rgb([10, 200, 30]));
        for q in [60u8, 75, 90] {
            let j = encode(&img, q).unwrap();
            let t = quant_tables(&j).unwrap();
            assert!(!t.is_empty());
            let est = estimate_quality(&t[0]);
            assert!((est as i32 - q as i32).abs() <= 2, "q={q} est={est}");
        }
        assert!(quant_tables(b"\xFF\xD8\xFF").is_ok());
        assert!(quant_tables(b"nope").is_err());
    }
}
