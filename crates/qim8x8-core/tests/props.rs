mod common;

use proptest::prelude::*;
use qim8x8_core::{PhotoParams, container, file_mode, photo};
use std::sync::OnceLock;

fn png() -> &'static [u8] {
    static P: OnceLock<Vec<u8>> = OnceLock::new();
    P.get_or_init(|| common::to_png(&common::mixed(96, 64)))
}

fn jpg() -> &'static [u8] {
    static P: OnceLock<Vec<u8>> = OnceLock::new();
    P.get_or_init(|| common::to_jpeg(&common::busy(640, 480), 90))
}

proptest! {
    // Argon2 runs twice per case; keep the case count moderate.
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn container_roundtrip(msg in "\\PC{0,200}", pw in "\\PC{0,30}") {
        let c = container::seal(&msg, pw.as_bytes(), container::Mode::File).unwrap();
        prop_assert_eq!(container::open(&c, pw.as_bytes()).unwrap(), msg);
    }

    #[test]
    fn file_roundtrip(msg in "\\PC{0,300}", pw in "\\PC{1,30}") {
        let out = file_mode::embed(png(), &msg, pw.as_bytes()).unwrap();
        prop_assert_eq!(file_mode::extract(&out, pw.as_bytes()).unwrap(), msg);
    }

    #[test]
    fn photo_roundtrip(msg in "\\PC{0,50}", pw in "\\PC{1,20}") {
        let params = PhotoParams { max_iterations: 3, ..PhotoParams::default() };
        let (out, _) = photo::embed(jpg(), &msg, pw.as_bytes(), &params).unwrap();
        prop_assert_eq!(photo::extract(&out, pw.as_bytes(), &params).unwrap(), msg);
    }

    #[test]
    fn random_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..400)) {
        let _ = container::open(&data, b"pw");
        let _ = qim8x8_core::extract(&data, b"pw", &PhotoParams::default());
        let _ = qim8x8_core::jpeg::quant_tables(&data);
    }
}
