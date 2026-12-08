//! Error type of the core library.

use thiserror::Error;

/// All failures the core can report. No code path in the core panics on bad input.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum Error {
    /// The password is wrong, the image carries no message, or the image was
    /// damaged beyond what error correction can repair. These cases cannot be
    /// told apart, because the password also selects the embedding positions.
    #[error("no message found: wrong password, no hidden message, or image damaged too much")]
    NoMessage,
    /// The container was read, but authentication failed (wrong password or tampering).
    #[error("authentication failed: wrong password or modified data")]
    WrongPassword,
    /// The container bytes are malformed (bad magic, version, length ...).
    #[error("invalid container: {0}")]
    InvalidContainer(&'static str),
    /// The message does not fit into the image with the current parameters.
    #[error("message too large: need {needed} bits, image offers {available}")]
    TooLarge { needed: usize, available: usize },
    /// The image is too small for the chosen mode.
    #[error("image too small: {0}")]
    ImageTooSmall(&'static str),
    /// Parameters are out of range.
    #[error("invalid parameter: {0}")]
    InvalidParameter(String),
    /// Image could not be decoded or encoded.
    #[error("image codec error: {0}")]
    Image(String),
    /// Decompressed text is not valid UTF-8 or decompression failed.
    #[error("payload is not valid text")]
    InvalidText,
    /// The operating system random number generator failed.
    #[error("random number generator failed")]
    Random,
    /// Key derivation failed.
    #[error("key derivation failed")]
    Kdf,
}

pub type Result<T> = std::result::Result<T, Error>;

impl From<image::ImageError> for Error {
    fn from(e: image::ImageError) -> Self {
        Error::Image(e.to_string())
    }
}
