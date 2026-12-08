//! Container format: compression, encryption and serialisation.
//!
//! Layout (all integers big endian):
//! ```text
//! magic "Q8" (2) | version (1) | mode (1) | flags (1) | ciphertext length u32 (4)
//! | salt (16) | nonce (24) | ciphertext + tag (len)
//! ```
//! Everything before the ciphertext is authenticated as associated data.

use crate::crypto::{self, NONCE_LEN, SALT_LEN, TAG_LEN};
use crate::error::{Error, Result};
use std::io::{Read, Write};

pub const MAGIC: [u8; 2] = *b"Q8";
pub const VERSION: u8 = 1;
pub const HEADER_LEN: usize = 2 + 1 + 1 + 1 + 4 + SALT_LEN + NONCE_LEN;
/// Bytes added to the (possibly compressed) plaintext.
pub const OVERHEAD: usize = HEADER_LEN + TAG_LEN;
/// Upper bound for a container, keeps allocations sane on garbage input.
pub const MAX_CONTAINER: usize = 64 * 1024 * 1024;

const FLAG_DEFLATE: u8 = 0x01;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    File = 0,
    Photo = 1,
}

impl Mode {
    fn from_u8(v: u8) -> Option<Mode> {
        match v {
            0 => Some(Mode::File),
            1 => Some(Mode::Photo),
            _ => None,
        }
    }
}

/// Compress with deflate, returns `None` if it does not make the data smaller.
fn compress(data: &[u8]) -> Option<Vec<u8>> {
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(data).ok()?;
    let out = enc.finish().ok()?;
    (out.len() < data.len()).then_some(out)
}

fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    flate2::read::DeflateDecoder::new(data)
        .take(MAX_CONTAINER as u64)
        .read_to_end(&mut out)
        .map_err(|_| Error::InvalidText)?;
    Ok(out)
}

/// Plaintext size after optional compression (what actually gets encrypted).
pub fn packed_len(message: &str) -> usize {
    compress(message.as_bytes()).map_or(message.len(), |c| c.len())
}

/// Build a sealed container for `message`.
pub fn seal(message: &str, password: &[u8], mode: Mode) -> Result<Vec<u8>> {
    let (flags, body) = match compress(message.as_bytes()) {
        Some(c) => (FLAG_DEFLATE, c),
        None => (0, message.as_bytes().to_vec()),
    };
    let salt: [u8; SALT_LEN] = crypto::random_bytes()?;
    let nonce: [u8; NONCE_LEN] = crypto::random_bytes()?;
    let ct_len = body.len() + TAG_LEN;
    if HEADER_LEN + ct_len > MAX_CONTAINER {
        return Err(Error::InvalidParameter("message too long".into()));
    }
    let mut out = Vec::with_capacity(HEADER_LEN + ct_len);
    out.extend_from_slice(&MAGIC);
    out.push(VERSION);
    out.push(mode as u8);
    out.push(flags);
    out.extend_from_slice(&(ct_len as u32).to_be_bytes());
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    let key = crypto::derive_key(password, &salt)?;
    let ct = crypto::encrypt(&key, &nonce, &out, &body)?;
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Parsed, not yet decrypted header.
#[derive(Debug, Clone, Copy)]
pub struct Header {
    pub mode: Mode,
    pub flags: u8,
    pub ct_len: usize,
}

impl Header {
    pub fn total_len(&self) -> usize {
        HEADER_LEN + self.ct_len
    }
}

/// Validate and parse the fixed-size header.
pub fn parse_header(data: &[u8]) -> Result<Header> {
    if data.len() < HEADER_LEN {
        return Err(Error::InvalidContainer("too short"));
    }
    if data[0..2] != MAGIC {
        return Err(Error::InvalidContainer("bad magic"));
    }
    if data[2] != VERSION {
        return Err(Error::InvalidContainer("unsupported version"));
    }
    let mode = Mode::from_u8(data[3]).ok_or(Error::InvalidContainer("unknown mode"))?;
    let flags = data[4];
    if flags & !FLAG_DEFLATE != 0 {
        return Err(Error::InvalidContainer("unknown flags"));
    }
    let ct_len = u32::from_be_bytes([data[5], data[6], data[7], data[8]]) as usize;
    if ct_len < TAG_LEN || HEADER_LEN + ct_len > MAX_CONTAINER {
        return Err(Error::InvalidContainer("bad length"));
    }
    Ok(Header {
        mode,
        flags,
        ct_len,
    })
}

/// Decrypt a complete container and return the message text.
pub fn open(data: &[u8], password: &[u8]) -> Result<String> {
    let h = parse_header(data)?;
    if data.len() < h.total_len() {
        return Err(Error::InvalidContainer("truncated"));
    }
    let salt = &data[9..9 + SALT_LEN];
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&data[9 + SALT_LEN..HEADER_LEN]);
    let key = crypto::derive_key(password, salt)?;
    let pt = crypto::decrypt(
        &key,
        &nonce,
        &data[..HEADER_LEN],
        &data[HEADER_LEN..h.total_len()],
    )?;
    let pt = if h.flags & FLAG_DEFLATE != 0 {
        decompress(&pt)?
    } else {
        pt
    };
    String::from_utf8(pt).map_err(|_| Error::InvalidText)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_wrong_password() {
        let msg = "Grüße 🎉 ".repeat(20);
        let c = seal(&msg, b"secret", Mode::File).unwrap();
        assert_eq!(c[4] & FLAG_DEFLATE, FLAG_DEFLATE);
        assert_eq!(open(&c, b"secret").unwrap(), msg);
        assert_eq!(open(&c, b"Secret"), Err(Error::WrongPassword));
    }

    #[test]
    fn tamper_detected() {
        let mut c = seal("hi", b"pw", Mode::Photo).unwrap();
        c[3] = 0; // change mode: authenticated as AAD
        assert_eq!(open(&c, b"pw"), Err(Error::WrongPassword));
        assert!(open(&c[..10], b"pw").is_err());
        assert!(open(b"garbage", b"pw").is_err());
    }
}
