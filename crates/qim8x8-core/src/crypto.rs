//! Key derivation, authenticated encryption and the keyed PRNG.

use crate::error::{Error, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use rand_chacha::ChaCha20Rng;
use rand_core::{Rng, SeedableRng};
use zeroize::Zeroizing;

pub const SALT_LEN: usize = 16;
pub const NONCE_LEN: usize = 24;
pub const TAG_LEN: usize = 16;

/// Fixed salt for the permutation key. The permutation must be known before the
/// random salt (stored inside the embedded data) can be read, so it uses a
/// constant, domain-separated salt.
const PERM_SALT: &[u8; SALT_LEN] = b"qim8x8/perm/v1\0\0";

fn argon2() -> Result<Argon2<'static>> {
    // OWASP recommended minimum for Argon2id: 19 MiB, 2 iterations, 1 lane.
    let params = Params::new(19 * 1024, 2, 1, Some(32)).map_err(|_| Error::Kdf)?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

/// Derive a 32-byte key from password and salt with Argon2id.
pub fn derive_key(password: &[u8], salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0u8; 32]);
    argon2()?
        .hash_password_into(password, salt, key.as_mut())
        .map_err(|_| Error::Kdf)?;
    Ok(key)
}

/// Key controlling embedding positions and dither values.
pub fn derive_perm_key(password: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    derive_key(password, PERM_SALT)
}

pub fn random_bytes<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|_| Error::Random)?;
    Ok(b)
}

pub fn encrypt(key: &[u8; 32], nonce: &[u8; NONCE_LEN], aad: &[u8], pt: &[u8]) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .encrypt(&XNonce::from(*nonce), Payload { msg: pt, aad })
        .map_err(|_| Error::Kdf)
}

pub fn decrypt(key: &[u8; 32], nonce: &[u8; NONCE_LEN], aad: &[u8], ct: &[u8]) -> Result<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt(&XNonce::from(*nonce), Payload { msg: ct, aad })
        .map_err(|_| Error::WrongPassword)
}

/// Deterministic keyed PRNG (ChaCha20) used for permutations and dither.
pub struct KeyedRng(ChaCha20Rng);

impl KeyedRng {
    /// `stream` separates independent uses of the same key.
    pub fn new(key: &[u8; 32], stream: u64) -> Self {
        let mut rng = ChaCha20Rng::from_seed(*key);
        rng.set_stream(stream);
        KeyedRng(rng)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0.next_u64()
    }

    /// Uniform integer in `0..n` (n > 0) without modulo bias (Lemire's method).
    pub fn below(&mut self, n: u64) -> u64 {
        debug_assert!(n > 0);
        loop {
            let x = self.0.next_u64();
            let m = (x as u128) * (n as u128);
            let low = m as u64;
            if low >= n.wrapping_neg() % n {
                return (m >> 64) as u64;
            }
        }
    }

    /// Uniform float in [0, 1).
    pub fn unit_f32(&mut self) -> f32 {
        (self.0.next_u32() >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Fisher-Yates permutation of `0..n`.
    pub fn permutation(&mut self, n: usize) -> Vec<u32> {
        let mut v: Vec<u32> = (0..n as u32).collect();
        for i in (1..n).rev() {
            let j = self.below(i as u64 + 1) as usize;
            v.swap(i, j);
        }
        v
    }
}

/// Incremental Fisher-Yates: yields a pseudo-random permutation of `0..n`
/// one element at a time, so only the needed prefix costs RNG calls.
pub struct PermIter {
    rng: KeyedRng,
    v: Vec<u32>,
    i: usize,
}

impl PermIter {
    pub fn new(rng: KeyedRng, n: usize) -> Self {
        PermIter {
            rng,
            v: (0..n as u32).collect(),
            i: 0,
        }
    }
}

impl Iterator for PermIter {
    type Item = usize;
    fn next(&mut self) -> Option<usize> {
        let n = self.v.len();
        if self.i >= n {
            return None;
        }
        let j = self.i + self.rng.below((n - self.i) as u64) as usize;
        self.v.swap(self.i, j);
        self.i += 1;
        Some(self.v[self.i - 1] as usize)
    }
}
