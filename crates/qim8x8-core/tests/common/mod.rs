#![allow(dead_code)]
//! Synthetic test images: calm (smooth gradients), busy (texture/noise) and
//! mixed (edges, flat and saturated areas).

use image::{ImageFormat, Rgb, RgbImage};
use std::io::Cursor;

/// Small deterministic hash-based noise in [0, 1).
fn noise(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x.wrapping_mul(374_761_393)
        ^ y.wrapping_mul(668_265_263)
        ^ seed.wrapping_mul(2_654_435_761);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0xFFFF) as f32 / 65536.0
}

fn smooth_noise(x: u32, y: u32, scale: f32, seed: u32) -> f32 {
    let (fx, fy) = (x as f32 / scale, y as f32 / scale);
    let (x0, y0) = (fx.floor() as u32, fy.floor() as u32);
    let (tx, ty) = (fx.fract(), fy.fract());
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let (sx, sy) = (s(tx), s(ty));
    let a = noise(x0, y0, seed) * (1.0 - sx) + noise(x0 + 1, y0, seed) * sx;
    let b = noise(x0, y0 + 1, seed) * (1.0 - sx) + noise(x0 + 1, y0 + 1, seed) * sx;
    a * (1.0 - sy) + b * sy
}

pub fn calm(w: u32, h: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        let g = x as f32 / w as f32;
        let v = y as f32 / h as f32;
        let n = smooth_noise(x, y, 90.0, 1) * 30.0;
        Rgb([
            (60.0 + 120.0 * g + n) as u8,
            (110.0 + 60.0 * v + n * 0.5) as u8,
            (200.0 - 80.0 * v) as u8,
        ])
    })
}

pub fn busy(w: u32, h: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        let t = smooth_noise(x, y, 6.0, 2) * 120.0 + noise(x, y, 3) * 60.0;
        let stripes = (((x + y) as f32 * 0.35).sin() * 25.0) + 60.0;
        Rgb([
            (t + stripes * 0.5) as u8,
            (t * 0.8 + 30.0) as u8,
            (stripes + noise(x, y, 4) * 50.0) as u8,
        ])
    })
}

pub fn mixed(w: u32, h: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        let cx = x as f32 - w as f32 * 0.6;
        let cy = y as f32 - h as f32 * 0.4;
        if cx * cx + cy * cy < (h as f32 * 0.2).powi(2) {
            Rgb([250, 250, 245]) // near-white disc (clipping)
        } else if x < w / 3 && y > h / 2 {
            Rgb([20, 20, 25]) // dark flat area
        } else {
            let n = smooth_noise(x, y, 20.0, 5) * 140.0;
            Rgb([
                (n + 50.0) as u8,
                (n * 0.6 + 70.0) as u8,
                (180.0 - n * 0.5) as u8,
            ])
        }
    })
}

pub fn to_png(img: &RgbImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

pub fn to_jpeg(img: &RgbImage, q: u8) -> Vec<u8> {
    qim8x8_core::jpeg::encode(img, q).unwrap()
}
