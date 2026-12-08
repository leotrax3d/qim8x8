//! qim8x8-core: hide short encrypted text messages in photos.
//!
//! * `file` mode: lossless LSB embedding, PNG output.
//! * `photo` mode: QIM in 8x8 DCT blocks of the luma channel with
//!   Reed-Solomon + repetition, robust against JPEG recompression.
//!
//! The core does no file or console I/O and spawns no threads, so it can be
//! compiled to WebAssembly.

pub mod analysis;
pub mod container;
pub mod crypto;
pub mod dct;
pub mod error;
pub mod file_mode;
pub mod jpeg;
pub mod photo;
pub mod rs;

pub use container::Mode;
pub use error::{Error, Result};
pub use photo::PhotoParams;

/// Extract a message, trying the modes that fit the input format: lossless
/// images are tried in `file` mode first, then every image in `photo` mode.
pub fn extract(
    image_bytes: &[u8],
    password: &[u8],
    params: &PhotoParams,
) -> Result<(Mode, String)> {
    let img = photo::load_oriented(image_bytes)?;
    let perm_key = crypto::derive_perm_key(password)?;
    let mut last = Error::NoMessage;
    if !jpeg::is_jpeg(image_bytes) {
        match file_mode::extract_with_key(&img.to_rgba8(), &perm_key, password) {
            Ok(m) => return Ok((Mode::File, m)),
            Err(e) => last = e,
        }
    }
    match photo::extract_with_key(&img.to_rgb8(), &perm_key, password, params) {
        Ok(m) => Ok((Mode::Photo, m)),
        // prefer the more specific error (e.g. authentication failure)
        Err(Error::NoMessage) => Err(last),
        Err(e) => Err(e),
    }
}
