//! Orthonormal 8x8 DCT-II / DCT-III (same scaling as the JPEG FDCT/IDCT).

use std::sync::OnceLock;

/// `COS[u][x] = C(u)/2 * cos((2x+1) u pi / 16)`, `C(0) = 1/sqrt(2)`, else 1.
fn cos_table() -> &'static [[f32; 8]; 8] {
    static T: OnceLock<[[f32; 8]; 8]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [[0f32; 8]; 8];
        for (u, row) in t.iter_mut().enumerate() {
            let cu = if u == 0 {
                std::f64::consts::FRAC_1_SQRT_2
            } else {
                1.0
            };
            for (x, v) in row.iter_mut().enumerate() {
                *v = (cu / 2.0
                    * ((2 * x + 1) as f64 * u as f64 * std::f64::consts::PI / 16.0).cos())
                    as f32;
            }
        }
        t
    })
}

/// Forward DCT of a row-major 8x8 block (`b[y*8+x]`). Output `F[v*8+u]`
/// (v = vertical frequency, u = horizontal), i.e. also row-major.
pub fn forward(b: &[f32; 64]) -> [f32; 64] {
    let c = cos_table();
    let mut tmp = [0f32; 64];
    for y in 0..8 {
        for u in 0..8 {
            tmp[y * 8 + u] = (0..8).map(|x| c[u][x] * b[y * 8 + x]).sum();
        }
    }
    let mut out = [0f32; 64];
    for v in 0..8 {
        for u in 0..8 {
            out[v * 8 + u] = (0..8).map(|y| c[v][y] * tmp[y * 8 + u]).sum();
        }
    }
    out
}

/// Inverse DCT.
pub fn inverse(f: &[f32; 64]) -> [f32; 64] {
    let c = cos_table();
    let mut tmp = [0f32; 64];
    for v in 0..8 {
        for x in 0..8 {
            tmp[v * 8 + x] = (0..8).map(|u| c[u][x] * f[v * 8 + u]).sum();
        }
    }
    let mut out = [0f32; 64];
    for y in 0..8 {
        for x in 0..8 {
            out[y * 8 + x] = (0..8).map(|v| c[v][y] * tmp[v * 8 + x]).sum();
        }
    }
    out
}

/// Single DCT coefficient at raster position `pos` (fast path for decoding).
pub fn coefficient(b: &[f32; 64], pos: usize) -> f32 {
    let c = cos_table();
    let (v, u) = (pos / 8, pos % 8);
    let mut s = 0.0;
    for y in 0..8 {
        let row: f32 = (0..8).map(|x| c[u][x] * b[y * 8 + x]).sum();
        s += c[v][y] * row;
    }
    s
}

/// Pixel-domain basis function of coefficient `pos`: adding `a * basis` to a
/// block changes that coefficient by exactly `a` and no other.
pub fn basis(pos: usize) -> [f32; 64] {
    let c = cos_table();
    let (v, u) = (pos / 8, pos % 8);
    let mut out = [0f32; 64];
    for y in 0..8 {
        for x in 0..8 {
            out[y * 8 + x] = c[v][y] * c[u][x];
        }
    }
    out
}

/// JPEG zig-zag order: `ZIGZAG[k]` is the raster index of the k-th coefficient.
pub const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let mut b = [0f32; 64];
        for (i, v) in b.iter_mut().enumerate() {
            *v = ((i * 37) % 255) as f32 - 128.0;
        }
        let f = forward(&b);
        let r = inverse(&f);
        for i in 0..64 {
            assert!((b[i] - r[i]).abs() < 1e-3);
        }
        for p in [0, 9, 17, 63] {
            assert!((coefficient(&b, p) - f[p]).abs() < 1e-3);
        }
        // DC of a constant block equals 8 * value
        let f = forward(&[1.0; 64]);
        assert!((f[0] - 8.0).abs() < 1e-4);
    }

    #[test]
    fn basis_is_unit() {
        let f = forward(&basis(10));
        for (i, v) in f.iter().enumerate() {
            let want = if i == 10 { 1.0 } else { 0.0 };
            assert!((v - want).abs() < 1e-5);
        }
    }
}
