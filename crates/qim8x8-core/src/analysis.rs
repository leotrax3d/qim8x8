//! Parameter suggestions from a measured channel.
//!
//! Model: the channel adds roughly Gaussian noise with standard deviation
//! `sigma` to every DCT coefficient. A QIM slot flips when the noise exceeds
//! `delta / 4`, so `p = 2 Q(delta / (4 sigma))`. Repetition is modelled as a
//! hard majority vote (soft decision is slightly better, so this is
//! conservative), Reed-Solomon as `t = parity / 2` correctable bytes per
//! 255-byte codeword.

use crate::photo::PhotoParams;

/// Complementary error function (Numerical Recipes `erfcc`, |error| < 1.2e-7).
fn erfc(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let r = t
        * (-z * z - 1.265_512_23
            + t * (1.000_023_68
                + t * (0.374_091_96
                    + t * (0.096_784_18
                        + t * (-0.186_288_06
                            + t * (0.278_868_07
                                + t * (-1.135_203_98
                                    + t * (1.488_515_87
                                        + t * (-0.822_152_23 + t * 0.170_872_77)))))))))
            .exp();
    if x >= 0.0 { r } else { 2.0 - r }
}

/// Gaussian tail probability Q(x).
fn q(x: f64) -> f64 {
    0.5 * erfc(x / std::f64::consts::SQRT_2)
}

/// Raw slot error probability for a step size and noise level.
pub fn raw_error(delta: f64, sigma: f64) -> f64 {
    if sigma <= 0.0 {
        return 0.0;
    }
    (2.0 * q(delta / (4.0 * sigma))).min(0.5)
}

/// Noise sigma that explains a measured raw bit error rate at step `delta`.
pub fn sigma_from_ber(delta: f64, ber: f64) -> f64 {
    let (mut lo, mut hi) = (1e-6, delta * 100.0);
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if raw_error(delta, mid) < ber {
            lo = mid
        } else {
            hi = mid
        }
    }
    0.5 * (lo + hi)
}

/// P(X > k) for X ~ Binomial(n, p).
fn binom_tail(n: usize, p: f64, k: usize) -> f64 {
    if p <= 0.0 {
        return 0.0;
    }
    if p >= 1.0 {
        return if k < n { 1.0 } else { 0.0 };
    }
    // log-space pmf summation
    let ln_fact = |m: usize| (1..=m).map(|i| (i as f64).ln()).sum::<f64>();
    let ln_n = ln_fact(n);
    let mut s = 0.0;
    for i in (k + 1)..=n {
        let ln = ln_n - ln_fact(i) - ln_fact(n - i)
            + i as f64 * p.ln()
            + (n - i) as f64 * (1.0 - p).ln();
        s += ln.exp();
    }
    s.min(1.0)
}

/// Probability that a 255-byte RS codeword fails after `rep`-fold repetition.
pub fn codeword_failure(p_raw: f64, rep: usize, parity: usize) -> f64 {
    // majority vote; ties (even rep) count half
    let p_bit = if rep % 2 == 1 {
        binom_tail(rep, p_raw, rep / 2)
    } else {
        binom_tail(rep, p_raw, rep / 2)
            + 0.5 * (binom_tail(rep, p_raw, rep / 2 - 1) - binom_tail(rep, p_raw, rep / 2))
    };
    let p_byte = 1.0 - (1.0 - p_bit).powi(8);
    binom_tail(255, p_byte, parity / 2)
}

/// Target probability of a failing codeword.
pub const TARGET_FAILURE: f64 = 1e-4;

#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    /// Noise sigma used for the model.
    pub sigma: f64,
    /// Smallest repetition reaching the target at the current delta (None: > 64).
    pub repetition_at_current_delta: Option<usize>,
    /// Smallest delta from the candidate list reaching the target at the current repetition.
    pub delta_at_current_repetition: Option<f32>,
    /// Suggested JPEG quality (estimated quality of the received image).
    pub quality: Option<u8>,
}

pub const DELTA_CANDIDATES: [f32; 9] = [16.0, 20.0, 24.0, 28.0, 32.0, 36.0, 40.0, 48.0, 56.0];

pub fn suggest(sigma: f64, params: &PhotoParams, received_quality: Option<u8>) -> Suggestion {
    let ok = |delta: f64, rep: usize| {
        codeword_failure(raw_error(delta, sigma), rep, params.ecc_parity) < TARGET_FAILURE
    };
    Suggestion {
        sigma,
        repetition_at_current_delta: (1..=64).find(|&r| ok(params.delta as f64, r)),
        delta_at_current_repetition: DELTA_CANDIDATES
            .iter()
            .copied()
            .find(|&d| ok(d as f64, params.repetition)),
        quality: received_quality,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_sanity() {
        assert!((erfc(0.0) - 1.0).abs() < 1e-6);
        assert!((q(1.96) - 0.025).abs() < 1e-3);
        let s = sigma_from_ber(28.0, 0.01);
        assert!((raw_error(28.0, s) - 0.01).abs() < 1e-4);
        assert!(codeword_failure(0.01, 3, 32) < codeword_failure(0.01, 1, 32));
        assert!(codeword_failure(0.0, 1, 32) == 0.0);
        let sug = suggest(s, &PhotoParams::default(), Some(80));
        assert!(sug.repetition_at_current_delta.is_some());
        let noisy = suggest(sigma_from_ber(28.0, 0.2), &PhotoParams::default(), None);
        assert!(noisy.delta_at_current_repetition.unwrap_or(99.0) > 28.0);
    }
}
