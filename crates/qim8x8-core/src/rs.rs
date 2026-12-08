//! Reed-Solomon over GF(256) (primitive polynomial 0x11d, first root alpha^0),
//! systematic encoding, Berlekamp-Massey + Chien + Forney decoding.

use std::sync::OnceLock;

struct Gf {
    exp: [u8; 512],
    log: [u8; 256],
}

fn gf() -> &'static Gf {
    static G: OnceLock<Gf> = OnceLock::new();
    G.get_or_init(|| {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u16 = 1;
        for (i, e) in exp.iter_mut().take(255).enumerate() {
            *e = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11d;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Gf { exp, log }
    })
}

fn mul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        return 0;
    }
    let g = gf();
    g.exp[g.log[a as usize] as usize + g.log[b as usize] as usize]
}

fn div(a: u8, b: u8) -> u8 {
    debug_assert!(b != 0);
    if a == 0 {
        return 0;
    }
    let g = gf();
    g.exp[(g.log[a as usize] as usize + 255 - g.log[b as usize] as usize) % 255]
}

fn pow_alpha(e: usize) -> u8 {
    gf().exp[e % 255]
}

fn inv(a: u8) -> u8 {
    div(1, a)
}

/// Evaluate a polynomial stored lowest degree first.
fn eval_low(p: &[u8], x: u8) -> u8 {
    p.iter().rev().fold(0, |acc, &c| mul(acc, x) ^ c)
}

fn generator(nsym: usize) -> Vec<u8> {
    // highest degree first
    let mut g = vec![1u8];
    for i in 0..nsym {
        let r = pow_alpha(i);
        let mut ng = vec![0u8; g.len() + 1];
        for (j, &c) in g.iter().enumerate() {
            ng[j] ^= c;
            ng[j + 1] ^= mul(c, r);
        }
        g = ng;
    }
    g
}

/// Append `nsym` parity bytes. `data.len() + nsym` must be at most 255.
pub fn encode(data: &[u8], nsym: usize) -> Vec<u8> {
    debug_assert!(data.len() + nsym <= 255);
    let g = generator(nsym);
    let mut buf = data.to_vec();
    buf.resize(data.len() + nsym, 0);
    for i in 0..data.len() {
        let coef = buf[i];
        if coef != 0 {
            for j in 1..g.len() {
                buf[i + j] ^= mul(g[j], coef);
            }
        }
    }
    buf[..data.len()].copy_from_slice(data);
    buf
}

fn syndromes(cw: &[u8], nsym: usize) -> Vec<u8> {
    (0..nsym)
        .map(|i| {
            let x = pow_alpha(i);
            cw.iter().fold(0, |acc, &c| mul(acc, x) ^ c)
        })
        .collect()
}

/// Correct a codeword in place. Returns the number of corrected bytes, or
/// `None` if the errors exceed the correction capability.
pub fn decode(cw: &mut [u8], nsym: usize) -> Option<usize> {
    let n = cw.len();
    if n > 255 || nsym >= n {
        return None;
    }
    let s = syndromes(cw, nsym);
    if s.iter().all(|&v| v == 0) {
        return Some(0);
    }
    // Berlekamp-Massey, polynomials lowest degree first.
    let mut c = vec![1u8];
    let mut b = vec![1u8];
    let mut l = 0usize;
    let mut m = 1usize;
    let mut bb = 1u8;
    for k in 0..nsym {
        let mut d = s[k];
        for i in 1..=l.min(c.len() - 1) {
            d ^= mul(c[i], s[k - i]);
        }
        if d == 0 {
            m += 1;
            continue;
        }
        let coef = div(d, bb);
        let mut nc = c.clone();
        if nc.len() < b.len() + m {
            nc.resize(b.len() + m, 0);
        }
        for (i, &bv) in b.iter().enumerate() {
            nc[i + m] ^= mul(coef, bv);
        }
        if 2 * l <= k {
            b = c;
            l = k + 1 - l;
            bb = d;
            m = 1;
        } else {
            m += 1;
        }
        c = nc;
    }
    while c.len() > 1 && *c.last().unwrap_or(&0) == 0 {
        c.pop();
    }
    if c.len() - 1 != l || 2 * l > nsym {
        return None;
    }
    // Chien search: error at power p (array index n-1-p) if Λ(α^-p) == 0.
    let mut powers = Vec::with_capacity(l);
    for p in 0..n {
        if eval_low(&c, inv(pow_alpha(p))) == 0 {
            powers.push(p);
        }
    }
    if powers.len() != l {
        return None;
    }
    // Forney: Ω = S·Λ mod x^nsym; e = X · Ω(X^-1) / Λ'(X^-1).
    let mut omega = vec![0u8; nsym];
    for (i, &sv) in s.iter().enumerate() {
        for (j, &cv) in c.iter().enumerate() {
            if i + j < nsym {
                omega[i + j] ^= mul(sv, cv);
            }
        }
    }
    let deriv: Vec<u8> = (1..c.len())
        .map(|i| if i % 2 == 1 { c[i] } else { 0 })
        .collect();
    for &p in &powers {
        let x = pow_alpha(p);
        let xi = inv(x);
        let den = eval_low(&deriv, xi);
        if den == 0 {
            return None;
        }
        let e = mul(x, div(eval_low(&omega, xi), den));
        cw[n - 1 - p] ^= e;
    }
    if syndromes(cw, nsym).iter().any(|&v| v != 0) {
        return None;
    }
    Some(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrects_up_to_half_parity() {
        let data: Vec<u8> = (0..100u8).map(|i| i.wrapping_mul(7)).collect();
        for nsym in [2usize, 8, 32] {
            let cw = encode(&data, nsym);
            assert_eq!(syndromes(&cw, nsym), vec![0; nsym]);
            for errs in 0..=nsym / 2 {
                let mut bad = cw.clone();
                for e in 0..errs {
                    bad[(e * 13 + 5) % cw.len()] ^= (e as u8).wrapping_mul(31) | 1;
                }
                assert_eq!(decode(&mut bad, nsym), Some(errs));
                assert_eq!(bad, cw);
            }
        }
    }

    #[test]
    fn too_many_errors_does_not_panic() {
        let cw = encode(&[1, 2, 3, 4, 5], 4);
        let mut bad = cw.clone();
        for b in bad.iter_mut() {
            *b ^= 0x55;
        }
        let r = decode(&mut bad, 4);
        assert!(r.is_none() || bad != cw);
    }
}
