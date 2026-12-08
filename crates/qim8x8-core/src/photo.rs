//! Mode B (`photo`): QIM in mid-frequency DCT coefficients of the luma channel,
//! protected by Reed-Solomon, interleaving and soft-decision repetition, and
//! pre-compensated for JPEG recompression by a channel-matching loop.
//!
//! Bit layout over the (key-permuted) list of slots, one slot being one
//! selected DCT coefficient of one 8x8 block:
//! ```text
//! [ preamble: 12 bytes (u32 container length + 8 RS parity) x pre_rep ]
//! [ payload: interleaved RS codewords of the container        x rep     ]
//! ```
//! Copy `j` of bit `i` sits at logical slot `start + j * nbits + i`, so all
//! copies of a bit are spread over the image. `rep` is chosen as large as the
//! image allows (at least `repetition`), and the decoder recomputes it from
//! the image size and the length in the preamble.

use crate::container::{self, Mode};
use crate::crypto::{self, KeyedRng};
use crate::dct;
use crate::error::{Error, Result};
use crate::jpeg;
use crate::rs;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage};
use std::io::Cursor;

const STREAM_PERM: u64 = 2;
const STREAM_DITHER: u64 = 3;
const PRE_DATA: usize = 4;
const PRE_PARITY: usize = 8;
const PRE_BITS: usize = (PRE_DATA + PRE_PARITY) * 8;
/// Fraction of slots (1/x) given to the preamble when the image is large.
const PRE_SHARE: usize = 20;
/// Channel-matching: re-strengthen slots whose error exceeds this fraction of delta.
const FIX_THRESHOLD: f32 = 0.18;
/// Channel-matching: fraction of the measured error that is pre-compensated.
const FIX_GAIN: f32 = 0.6;

/// Tunable parameters of photo mode. Embedder and extractor must agree on
/// `delta`, `coeffs`, `repetition` and `ecc_parity`.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoParams {
    /// Longest image side after preprocessing (pixels).
    pub max_side: u32,
    /// JPEG quality of the output and of the simulated channel.
    pub quality: u8,
    /// QIM step size in DCT units (same scale as JPEG coefficients).
    pub delta: f32,
    /// Zig-zag indices (1..=63) of the coefficients used in every block.
    pub coeffs: Vec<usize>,
    /// Minimum repetition factor of every payload bit.
    pub repetition: usize,
    /// Reed-Solomon parity bytes per codeword (corrects half as many byte errors).
    pub ecc_parity: usize,
    /// Iteration limit of the channel-matching loop (0 disables it).
    pub max_iterations: usize,
}

impl Default for PhotoParams {
    fn default() -> Self {
        PhotoParams {
            max_side: 1600,
            quality: 75,
            delta: 28.0,
            coeffs: vec![4, 5],
            repetition: 3,
            ecc_parity: 32,
            max_iterations: 10,
        }
    }
}

impl PhotoParams {
    pub fn validate(&self) -> Result<()> {
        let bad = |s: &str| Err(Error::InvalidParameter(s.into()));
        if self.max_side < 64 {
            return bad("max side must be at least 64");
        }
        if !(1..=100).contains(&self.quality) {
            return bad("quality must be 1..=100");
        }
        if !(self.delta.is_finite() && (1.0..=500.0).contains(&self.delta)) {
            return bad("delta must be within 1..=500");
        }
        if self.coeffs.is_empty() || self.coeffs.len() > 16 {
            return bad("between 1 and 16 coefficients required");
        }
        let mut seen = [false; 64];
        for &c in &self.coeffs {
            if !(1..=63).contains(&c) || seen[c] {
                return bad("coefficients must be distinct zig-zag indices 1..=63");
            }
            seen[c] = true;
        }
        if !(1..=1000).contains(&self.repetition) {
            return bad("repetition must be 1..=1000");
        }
        if !(2..=128).contains(&self.ecc_parity) || !self.ecc_parity.is_multiple_of(2) {
            return bad("ecc parity must be even and within 2..=128");
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- planes ---

/// Luma/chroma planes of an image whose sides are multiples of 8.
#[derive(Clone)]
struct Planes {
    w: usize,
    h: usize,
    y: Vec<f32>,
    cb: Vec<f32>,
    cr: Vec<f32>,
}

fn luma(p: &image::Rgb<u8>) -> f32 {
    0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32
}

impl Planes {
    fn from_rgb(img: &RgbImage) -> Planes {
        let (w, h) = (img.width() as usize, img.height() as usize);
        let mut pl = Planes {
            w,
            h,
            y: vec![0.0; w * h],
            cb: vec![0.0; w * h],
            cr: vec![0.0; w * h],
        };
        for (i, p) in img.pixels().enumerate() {
            let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
            pl.y[i] = luma(p);
            pl.cb[i] = 128.0 - 0.168_736 * r - 0.331_264 * g + 0.5 * b;
            pl.cr[i] = 128.0 + 0.5 * r - 0.418_688 * g - 0.081_312 * b;
        }
        pl
    }

    fn to_rgb(&self) -> RgbImage {
        let mut img = RgbImage::new(self.w as u32, self.h as u32);
        for (i, p) in img.pixels_mut().enumerate() {
            let (y, cb, cr) = (self.y[i], self.cb[i] - 128.0, self.cr[i] - 128.0);
            let c = |v: f32| v.round().clamp(0.0, 255.0) as u8;
            *p = image::Rgb([
                c(y + 1.402 * cr),
                c(y - 0.344_136 * cb - 0.714_136 * cr),
                c(y + 1.772 * cb),
            ]);
        }
        img
    }
}

fn luma_plane(img: &RgbImage, w: usize, h: usize) -> Vec<f32> {
    let mut y = vec![0.0; w * h];
    for r in 0..h {
        for c in 0..w {
            y[r * w + c] = luma(img.get_pixel(c as u32, r as u32));
        }
    }
    y
}

fn block(y: &[f32], w: usize, b: usize) -> [f32; 64] {
    let bw = w / 8;
    let (bx, by) = (b % bw, b / bw);
    let mut out = [0f32; 64];
    for r in 0..8 {
        let row = (by * 8 + r) * w + bx * 8;
        out[r * 8..r * 8 + 8].copy_from_slice(&y[row..row + 8]);
    }
    out
}

fn add_basis(y: &mut [f32], w: usize, b: usize, basis: &[f32; 64], amount: f32) {
    let bw = w / 8;
    let (bx, by) = (b % bw, b / bw);
    for r in 0..8 {
        let row = (by * 8 + r) * w + bx * 8;
        for c in 0..8 {
            y[row + c] += amount * basis[r * 8 + c];
        }
    }
}

// ------------------------------------------------------------------- QIM ---

fn qim_embed(c: f32, bit: u8, dither: f32, delta: f32) -> f32 {
    let off = dither + bit as f32 * delta / 2.0;
    delta * ((c - off) / delta).round() + off
}

/// Soft value in [-1, 1]: +1 at a lattice point of bit 1, -1 at bit 0.
fn qim_soft(c: f32, dither: f32, delta: f32) -> f32 {
    let t = (c - dither) / delta;
    let frac = (t - t.round()).abs();
    4.0 * frac - 1.0
}

// ---------------------------------------------------------------- layout ---

/// Geometry and keyed material for one image size.
struct Layout {
    w: usize,
    blocks: usize,
    total: usize,
    pre_rep: usize,
    /// logical slot -> physical slot
    perm: Vec<u32>,
    /// dither per physical slot
    dither: Vec<f32>,
    /// raster positions of the selected coefficients
    pos: Vec<usize>,
    delta: f32,
}

impl Layout {
    fn new(w: usize, h: usize, params: &PhotoParams, perm_key: &[u8; 32]) -> Result<Layout> {
        let blocks = (w / 8) * (h / 8);
        let total = blocks * params.coeffs.len();
        let pre_rep = (2 * params.repetition).max(total / (PRE_BITS * PRE_SHARE));
        if total < pre_rep * PRE_BITS + 8 {
            return Err(Error::ImageTooSmall("not enough 8x8 blocks"));
        }
        let perm = KeyedRng::new(perm_key, STREAM_PERM).permutation(total);
        let mut drng = KeyedRng::new(perm_key, STREAM_DITHER);
        let dither = (0..total)
            .map(|_| (drng.unit_f32() - 0.5) * params.delta)
            .collect();
        let pos = params.coeffs.iter().map(|&z| dct::ZIGZAG[z]).collect();
        Ok(Layout {
            w,
            blocks,
            total,
            pre_rep,
            perm,
            dither,
            pos,
            delta: params.delta,
        })
    }

    fn pre_slots(&self) -> usize {
        self.pre_rep * PRE_BITS
    }

    fn payload_slots(&self) -> usize {
        self.total - self.pre_slots()
    }

    /// (block, raster position) of a physical slot.
    fn locate(&self, phys: usize) -> (usize, usize) {
        let k = self.pos.len();
        (phys / k, self.pos[phys % k])
    }

    /// Soft values per *logical* slot.
    fn read_soft(&self, y: &[f32]) -> Vec<f32> {
        let k = self.pos.len();
        let mut phys_soft = vec![0f32; self.total];
        for b in 0..self.blocks {
            let blk = block(y, self.w, b);
            for (ci, &p) in self.pos.iter().enumerate() {
                let s = b * k + ci;
                phys_soft[s] = qim_soft(dct::coefficient(&blk, p), self.dither[s], self.delta);
            }
        }
        self.perm.iter().map(|&p| phys_soft[p as usize]).collect()
    }
}

// ----------------------------------------------------------- framing -------

fn chunk_sizes(len: usize, parity: usize) -> Vec<usize> {
    let k = 255 - parity;
    let n = len.div_ceil(k).max(1);
    (0..n).map(|i| len / n + usize::from(i < len % n)).collect()
}

fn codeword_bytes(len: usize, parity: usize) -> usize {
    len + chunk_sizes(len, parity).len() * parity
}

/// Byte-interleave codewords column-wise.
fn interleave(cws: &[Vec<u8>]) -> Vec<u8> {
    let max = cws.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..max {
        for cw in cws {
            if let Some(&b) = cw.get(i) {
                out.push(b);
            }
        }
    }
    out
}

fn deinterleave(data: &[u8], sizes: &[usize]) -> Vec<Vec<u8>> {
    let mut cws: Vec<Vec<u8>> = sizes.iter().map(|&s| Vec::with_capacity(s)).collect();
    let max = sizes.iter().copied().max().unwrap_or(0);
    let mut it = data.iter();
    for i in 0..max {
        for (cw, &s) in cws.iter_mut().zip(sizes) {
            if i < s
                && let Some(&b) = it.next()
            {
                cw.push(b);
            }
        }
    }
    cws
}

fn to_bits(bytes: &[u8]) -> Vec<u8> {
    bytes
        .iter()
        .flat_map(|b| (0..8).rev().map(move |k| (b >> k) & 1))
        .collect()
}

fn from_soft(sums: &[f32]) -> Vec<u8> {
    sums.chunks(8)
        .map(|c| c.iter().fold(0u8, |acc, &s| (acc << 1) | u8::from(s > 0.0)))
        .collect()
}

/// Logical-slot bit assignment for a container: `Some(bit)` for used slots.
fn frame(container: &[u8], layout: &Layout, params: &PhotoParams) -> Result<Vec<Option<u8>>> {
    let len = container.len();
    let pre = rs::encode(&(len as u32).to_be_bytes(), PRE_PARITY);
    let pre_bits = to_bits(&pre);
    let sizes = chunk_sizes(len, params.ecc_parity);
    let mut cws = Vec::new();
    let mut off = 0;
    for s in sizes {
        cws.push(rs::encode(&container[off..off + s], params.ecc_parity));
        off += s;
    }
    let bits = to_bits(&interleave(&cws));
    let needed = bits.len() * params.repetition;
    let available = layout.payload_slots();
    if needed > available {
        return Err(Error::TooLarge { needed, available });
    }
    let rep = available / bits.len();
    let mut slots = vec![None; layout.total];
    for j in 0..layout.pre_rep {
        for (i, &b) in pre_bits.iter().enumerate() {
            slots[j * PRE_BITS + i] = Some(b);
        }
    }
    let start = layout.pre_slots();
    for j in 0..rep {
        for (i, &b) in bits.iter().enumerate() {
            slots[start + j * bits.len() + i] = Some(b);
        }
    }
    Ok(slots)
}

/// Recover the container bytes from soft values (no decryption).
fn deframe(soft: &[f32], layout: &Layout, params: &PhotoParams) -> Result<Vec<u8>> {
    let mut sums = [0f32; PRE_BITS];
    for j in 0..layout.pre_rep {
        for (i, s) in sums.iter_mut().enumerate() {
            *s += soft[j * PRE_BITS + i];
        }
    }
    let mut pre = from_soft(&sums);
    rs::decode(&mut pre, PRE_PARITY).ok_or(Error::NoMessage)?;
    let len = u32::from_be_bytes([pre[0], pre[1], pre[2], pre[3]]) as usize;
    if !(container::OVERHEAD..=container::MAX_CONTAINER).contains(&len) {
        return Err(Error::NoMessage);
    }
    let nbits = codeword_bytes(len, params.ecc_parity) * 8;
    let rep = layout.payload_slots() / nbits;
    if rep == 0 {
        return Err(Error::NoMessage);
    }
    let start = layout.pre_slots();
    let mut sums = vec![0f32; nbits];
    for j in 0..rep {
        for (i, s) in sums.iter_mut().enumerate() {
            *s += soft[start + j * nbits + i];
        }
    }
    let sizes = chunk_sizes(len, params.ecc_parity);
    let cw_sizes: Vec<usize> = sizes.iter().map(|s| s + params.ecc_parity).collect();
    let mut out = Vec::with_capacity(len);
    for (mut cw, s) in deinterleave(&from_soft(&sums), &cw_sizes)
        .into_iter()
        .zip(sizes)
    {
        rs::decode(&mut cw, params.ecc_parity).ok_or(Error::NoMessage)?;
        out.extend_from_slice(&cw[..s]);
    }
    Ok(out)
}

// -------------------------------------------------------------- images -----

/// Decode any supported image and apply its EXIF orientation.
pub fn load_oriented(bytes: &[u8]) -> Result<DynamicImage> {
    let mut dec = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| Error::Image(e.to_string()))?
        .into_decoder()?;
    let orientation = dec.orientation()?;
    let mut img = DynamicImage::from_decoder(dec)?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Scale to `max_side` and center-crop to multiples of 8.
pub fn preprocess(img: &DynamicImage, max_side: u32) -> Result<RgbImage> {
    let mut rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    let long = w.max(h);
    if long > max_side {
        let s = max_side as f64 / long as f64;
        let nw = ((w as f64 * s).round() as u32).max(1);
        let nh = ((h as f64 * s).round() as u32).max(1);
        rgb = image::imageops::resize(&rgb, nw, nh, FilterType::Lanczos3);
    }
    crop8(&rgb, true)
}

/// Crop to multiples of 8, centered or from the top-left corner.
fn crop8(rgb: &RgbImage, center: bool) -> Result<RgbImage> {
    let (w, h) = rgb.dimensions();
    let (cw, ch) = (w / 8 * 8, h / 8 * 8);
    if cw < 8 || ch < 8 {
        return Err(Error::ImageTooSmall("smaller than 8x8"));
    }
    if (cw, ch) == (w, h) {
        return Ok(rgb.clone());
    }
    let (x, y) = if center {
        ((w - cw) / 2, (h - ch) / 2)
    } else {
        (0, 0)
    };
    Ok(image::imageops::crop_imm(rgb, x, y, cw, ch).to_image())
}

// --------------------------------------------------------------- public ----

/// Capacity of an already preprocessed image size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capacity {
    pub width: u32,
    pub height: u32,
    pub slots: usize,
    /// Maximum message bytes (UTF-8, before compression).
    pub message_bytes: usize,
}

pub fn capacity_for_size(width: u32, height: u32, params: &PhotoParams) -> Result<Capacity> {
    params.validate()?;
    let (w, h) = (width as usize / 8 * 8, height as usize / 8 * 8);
    let blocks = (w / 8) * (h / 8);
    let total = blocks * params.coeffs.len();
    let pre_rep = (2 * params.repetition).max(total / (PRE_BITS * PRE_SHARE));
    let payload = total.saturating_sub(pre_rep * PRE_BITS);
    let max_cw = payload / params.repetition / 8;
    // largest container length whose codewords fit
    let mut len = max_cw;
    while len > 0 && codeword_bytes(len, params.ecc_parity) > max_cw {
        len -= 1;
    }
    Ok(Capacity {
        width: w as u32,
        height: h as u32,
        slots: total,
        message_bytes: len.saturating_sub(container::OVERHEAD),
    })
}

/// Capacity for an input image (after the same preprocessing as `embed`).
pub fn capacity(image_bytes: &[u8], params: &PhotoParams) -> Result<Capacity> {
    params.validate()?;
    let img = load_oriented(image_bytes)?;
    let (w, h) = (img.width(), img.height());
    let long = w.max(h);
    let (w, h) = if long > params.max_side {
        let s = params.max_side as f64 / long as f64;
        ((w as f64 * s).round() as u32, (h as f64 * s).round() as u32)
    } else {
        (w, h)
    };
    capacity_for_size(w, h, params)
}

/// Result of an embedding run.
#[derive(Debug, Clone)]
pub struct EmbedReport {
    pub width: u32,
    pub height: u32,
    pub container_bytes: usize,
    pub used_slots: usize,
    pub total_slots: usize,
    /// Wrong raw slot bits after the simulated channel, per loop iteration.
    pub wrong_bits_per_iteration: Vec<usize>,
    /// Raw bit error rate of the output after one more recompression.
    pub final_raw_ber: f64,
    /// Whether the container survived the simulated recompression.
    pub verified: bool,
}

/// Embed `message` and return the output JPEG plus a report.
pub fn embed(
    image_bytes: &[u8],
    message: &str,
    password: &[u8],
    params: &PhotoParams,
) -> Result<(Vec<u8>, EmbedReport)> {
    params.validate()?;
    let rgb = preprocess(&load_oriented(image_bytes)?, params.max_side)?;
    let data = container::seal(message, password, Mode::Photo)?;
    let perm_key = crypto::derive_perm_key(password)?;
    embed_container(&rgb, &data, &perm_key, params)
}

fn embed_container(
    rgb: &RgbImage,
    data: &[u8],
    perm_key: &[u8; 32],
    params: &PhotoParams,
) -> Result<(Vec<u8>, EmbedReport)> {
    let mut planes = Planes::from_rgb(rgb);
    let (w, h) = (planes.w, planes.h);
    let layout = Layout::new(w, h, params, perm_key)?;
    let slots = frame(data, &layout, params)?;
    let bases: Vec<[f32; 64]> = layout.pos.iter().map(|&p| dct::basis(p)).collect();
    let k = layout.pos.len();

    // (physical slot, bit, lattice target)
    let mut used: Vec<(usize, u8, f32)> = Vec::new();
    for (logical, bit) in slots.iter().enumerate() {
        if let Some(bit) = *bit {
            used.push((layout.perm[logical] as usize, bit, 0.0));
        }
    }
    used.sort_unstable_by_key(|u| u.0);

    // Initial QIM embedding (bases are orthogonal, so per-slot updates commute).
    let mut cur_block = usize::MAX;
    let mut blk = [0f32; 64];
    for u in used.iter_mut() {
        let (b, p) = layout.locate(u.0);
        if b != cur_block {
            blk = block(&planes.y, w, b);
            cur_block = b;
        }
        let c = dct::coefficient(&blk, p);
        u.2 = qim_embed(c, u.1, layout.dither[u.0], params.delta);
        add_basis(&mut planes.y, w, b, &bases[u.0 % k], u.2 - c);
    }

    // Channel matching: encode, recompress, measure, pre-compensate.
    let mut history = Vec::new();
    let mut best: Option<(usize, Vec<u8>)> = None;
    for iter in 0..=params.max_iterations {
        let out = jpeg::encode(&planes.to_rgb(), params.quality)?;
        let rx = jpeg::recompress(&jpeg::decode(&out)?, params.quality)?;
        let ry = luma_plane(&rx, w, h);
        let mut wrong = 0;
        let mut fixes = Vec::new();
        cur_block = usize::MAX;
        for &(phys, bit, target) in &used {
            let (b, p) = layout.locate(phys);
            if b != cur_block {
                blk = block(&ry, w, b);
                cur_block = b;
            }
            let r = dct::coefficient(&blk, p);
            let soft = qim_soft(r, layout.dither[phys], params.delta);
            let is_wrong = (soft > 0.0) != (bit == 1);
            wrong += usize::from(is_wrong);
            // Only touch slots that flipped or are close to the decision
            // boundary (|err| = delta/4); nudging every slot makes the JPEG
            // quantiser oscillate between bins.
            let err = target - r;
            if is_wrong || err.abs() > params.delta * FIX_THRESHOLD {
                fixes.push((b, phys % k, err));
            }
        }
        history.push(wrong);
        if best.as_ref().is_none_or(|(bw, _)| wrong < *bw) {
            best = Some((wrong, out));
        }
        if wrong == 0 || iter == params.max_iterations {
            break;
        }
        for (b, ci, err) in fixes {
            add_basis(&mut planes.y, w, b, &bases[ci], FIX_GAIN * err);
        }
    }
    let (_, out) = best.ok_or(Error::Image("encoding failed".into()))?;

    // Verify against one more recompression at the target quality.
    let rx = jpeg::recompress(&jpeg::decode(&out)?, params.quality)?;
    let soft = layout.read_soft(&luma_plane(&rx, w, h));
    let (errs, n) = count_errors(&soft, &slots);
    let verified = deframe(&soft, &layout, params).is_ok_and(|d| d == data);
    let report = EmbedReport {
        width: w as u32,
        height: h as u32,
        container_bytes: data.len(),
        used_slots: used.len(),
        total_slots: layout.total,
        wrong_bits_per_iteration: history,
        final_raw_ber: errs as f64 / n.max(1) as f64,
        verified,
    };
    Ok((out, report))
}

fn count_errors(soft: &[f32], slots: &[Option<u8>]) -> (usize, usize) {
    let mut errs = 0;
    let mut n = 0;
    for (s, b) in soft.iter().zip(slots) {
        if let Some(b) = b {
            n += 1;
            if (*s > 0.0) != (*b == 1) {
                errs += 1;
            }
        }
    }
    (errs, n)
}

/// Container bytes from a received image (no decryption).
fn read_container(rgb: &RgbImage, perm_key: &[u8; 32], params: &PhotoParams) -> Result<Vec<u8>> {
    let rgb = crop8(rgb, false)?;
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let layout = Layout::new(w, h, params, perm_key)?;
    deframe(&layout.read_soft(&luma_plane(&rgb, w, h)), &layout, params)
}

pub fn extract_with_key(
    rgb: &RgbImage,
    perm_key: &[u8; 32],
    password: &[u8],
    params: &PhotoParams,
) -> Result<String> {
    params.validate()?;
    let data = read_container(rgb, perm_key, params)?;
    let h = container::parse_header(&data).map_err(|_| Error::NoMessage)?;
    if h.mode != Mode::Photo {
        return Err(Error::NoMessage);
    }
    container::open(&data, password)
}

pub fn extract(image_bytes: &[u8], password: &[u8], params: &PhotoParams) -> Result<String> {
    let rgb = load_oriented(image_bytes)?.to_rgb8();
    let perm_key = crypto::derive_perm_key(password)?;
    extract_with_key(&rgb, &perm_key, password, params)
}

// ------------------------------------------------------------- analysis ----

/// Raw measurement of a received image against the reference (embedded) one.
#[derive(Debug, Clone)]
pub struct ChannelMeasurement {
    /// Raw bit error rate over all used slots.
    pub raw_ber: f64,
    /// RMS change of the used DCT coefficients (noise sigma of the channel).
    pub noise_sigma: f64,
    /// Whether the full container was recovered after error correction.
    pub success: bool,
}

/// Holds what is needed to measure channels against a reference image.
pub struct Reference {
    layout: Layout,
    slots: Vec<Option<u8>>,
    coeffs: Vec<f32>,
    data: Vec<u8>,
    params: PhotoParams,
    width: u32,
    height: u32,
}

impl Reference {
    /// Decode the reference (e.g. the produced `out.jpg`) with the password.
    pub fn new(image_bytes: &[u8], password: &[u8], params: &PhotoParams) -> Result<Reference> {
        params.validate()?;
        let rgb = crop8(&load_oriented(image_bytes)?.to_rgb8(), false)?;
        let perm_key = crypto::derive_perm_key(password)?;
        let data = read_container(&rgb, &perm_key, params)?;
        // make sure the password is right (authenticates the container)
        container::open(&data, password)?;
        let (w, h) = (rgb.width() as usize, rgb.height() as usize);
        let layout = Layout::new(w, h, params, &perm_key)?;
        let slots = frame(&data, &layout, params)?;
        let coeffs = Self::coefficients(&layout, &luma_plane(&rgb, w, h));
        Ok(Reference {
            layout,
            slots,
            coeffs,
            data,
            params: params.clone(),
            width: w as u32,
            height: h as u32,
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn slots(&self) -> (usize, usize) {
        (self.slots.iter().flatten().count(), self.layout.total)
    }

    pub fn container_len(&self) -> usize {
        self.data.len()
    }

    /// Coefficients per logical slot.
    fn coefficients(layout: &Layout, y: &[f32]) -> Vec<f32> {
        let k = layout.pos.len();
        let mut phys = vec![0f32; layout.total];
        for b in 0..layout.blocks {
            let blk = block(y, layout.w, b);
            for (ci, &p) in layout.pos.iter().enumerate() {
                phys[b * k + ci] = dct::coefficient(&blk, p);
            }
        }
        layout.perm.iter().map(|&p| phys[p as usize]).collect()
    }

    /// Measure a received image; it must have the reference's dimensions.
    pub fn measure(&self, received: &RgbImage) -> Result<ChannelMeasurement> {
        if received.dimensions() != (self.width, self.height) {
            return Err(Error::InvalidParameter(format!(
                "received image is {}x{}, expected {}x{}",
                received.width(),
                received.height(),
                self.width,
                self.height
            )));
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let y = luma_plane(received, w, h);
        let soft = self.layout.read_soft(&y);
        let (errs, n) = count_errors(&soft, &self.slots);
        let rc = Self::coefficients(&self.layout, &y);
        let mut sq = 0f64;
        for ((a, b), s) in self.coeffs.iter().zip(&rc).zip(&self.slots) {
            if s.is_some() {
                sq += ((a - b) as f64).powi(2);
            }
        }
        let success = deframe(&soft, &self.layout, &self.params).is_ok_and(|d| d == self.data);
        Ok(ChannelMeasurement {
            raw_ber: errs as f64 / n.max(1) as f64,
            noise_sigma: (sq / n.max(1) as f64).sqrt(),
            success,
        })
    }
}

/// Simulate WhatsApp-like processing: optional downscale (and upscale back to
/// the original size so the decoder can try), then JPEG recompression.
pub fn simulate_channel(img: &RgbImage, quality: u8, resize: Option<u32>) -> Result<RgbImage> {
    let (w, h) = img.dimensions();
    let mut cur = img.clone();
    if let Some(max) = resize {
        let long = w.max(h);
        if long > max {
            let s = max as f64 / long as f64;
            let nw = ((w as f64 * s).round() as u32).max(1);
            let nh = ((h as f64 * s).round() as u32).max(1);
            let small = image::imageops::resize(&cur, nw, nh, FilterType::Lanczos3);
            let small = jpeg::recompress(&small, quality)?;
            return Ok(image::imageops::resize(&small, w, h, FilterType::Lanczos3));
        }
    }
    cur = jpeg::recompress(&cur, quality)?;
    Ok(cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qim_roundtrip() {
        for &d in &[-5.0f32, 0.0, 3.3] {
            for &c in &[-100.0f32, -3.0, 0.0, 7.5, 250.0] {
                for bit in 0..2u8 {
                    let q = qim_embed(c, bit, d, 20.0);
                    assert!((q - c).abs() <= 10.0 + 1e-3);
                    let s = qim_soft(q, d, 20.0);
                    assert!(if bit == 1 { s > 0.99 } else { s < -0.99 }, "{c} {bit} {s}");
                    // small noise keeps the decision
                    assert_eq!(qim_soft(q + 4.0, d, 20.0) > 0.0, bit == 1);
                }
            }
        }
    }

    #[test]
    fn interleave_roundtrip() {
        let sizes = chunk_sizes(600, 32);
        assert_eq!(sizes.iter().sum::<usize>(), 600);
        assert!(sizes.iter().all(|&s| s + 32 <= 255));
        let cws: Vec<Vec<u8>> = sizes
            .iter()
            .map(|&s| (0..s).map(|i| i as u8).collect())
            .collect();
        assert_eq!(deinterleave(&interleave(&cws), &sizes), cws);
    }
}
