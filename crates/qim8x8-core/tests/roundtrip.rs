mod common;

use qim8x8_core::{Error, Mode, PhotoParams, extract, file_mode, photo};

const MSG: &str = "Grüße aus Köln! Übermorgen Treffpunkt: Straße 7 ✅ 🐈‍⬛🎉 — ñ, ß, 中文";

#[test]
fn file_mode_roundtrip_png_and_jpeg_input() {
    let img = common::mixed(200, 150);
    for input in [common::to_png(&img), common::to_jpeg(&img, 90)] {
        let out = file_mode::embed(&input, MSG, "pässwörd".as_bytes()).unwrap();
        assert!(out.starts_with(b"\x89PNG"));
        assert_eq!(
            file_mode::extract(&out, "pässwörd".as_bytes()).unwrap(),
            MSG
        );
        let (mode, m) = extract(&out, "pässwörd".as_bytes(), &PhotoParams::default()).unwrap();
        assert_eq!((mode, m.as_str()), (Mode::File, MSG));
    }
}

#[test]
fn file_mode_too_large() {
    let input = common::to_png(&common::calm(16, 16));
    let long = "x".repeat(2000) + &"ü€".repeat(500);
    match file_mode::embed(&input, &long, b"pw") {
        Err(Error::TooLarge { .. }) => {}
        other => panic!("{other:?}"),
    }
}

#[test]
fn photo_mode_roundtrip() {
    let input = common::to_jpeg(&common::busy(480, 360), 92);
    let params = PhotoParams::default();
    let (out, report) = photo::embed(&input, MSG, b"secret", &params).unwrap();
    assert!(report.verified);
    assert_eq!((report.width, report.height), (480, 360));
    assert!(out.starts_with(&[0xFF, 0xD8]));
    let (mode, m) = extract(&out, b"secret", &params).unwrap();
    assert_eq!((mode, m.as_str()), (Mode::Photo, MSG));
}

#[test]
fn photo_mode_scales_and_crops() {
    let input = common::to_png(&common::calm(1003, 517));
    let params = PhotoParams {
        max_side: 640,
        ..PhotoParams::default()
    };
    let cap = photo::capacity(&input, &params).unwrap();
    assert_eq!((cap.width % 8, cap.height % 8), (0, 0));
    assert!(cap.width <= 640);
    let (out, report) = photo::embed(&input, "hallo", b"pw", &params).unwrap();
    assert_eq!((report.width, report.height), (cap.width, cap.height));
    assert_eq!(photo::extract(&out, b"pw", &params).unwrap(), "hallo");
}

#[test]
fn wrong_password_is_an_error() {
    let png = common::to_png(&common::busy(160, 120));
    let out = file_mode::embed(&png, "geheim", b"right").unwrap();
    assert!(matches!(
        extract(&out, b"wrong", &PhotoParams::default()),
        Err(Error::NoMessage | Error::WrongPassword)
    ));

    let params = PhotoParams::default();
    let (out, _) = photo::embed(
        &common::to_png(&common::busy(640, 480)),
        "geheim",
        b"right",
        &params,
    )
    .unwrap();
    assert_eq!(
        photo::extract(&out, b"wrong", &params),
        Err(Error::NoMessage)
    );
    assert!(extract(&out, b"wrong", &params).is_err());
}

#[test]
fn garbage_input_is_an_error() {
    let params = PhotoParams::default();
    for bytes in [
        &b""[..],
        b"hello world",
        b"\xFF\xD8\xFF\xE0garbage",
        b"\x89PNG\r\n\x1a\nxx",
    ] {
        assert!(extract(bytes, b"pw", &params).is_err());
        assert!(file_mode::embed(bytes, "m", b"pw").is_err());
        assert!(photo::embed(bytes, "m", b"pw", &params).is_err());
    }
    // Valid images without a message.
    let clean_png = common::to_png(&common::calm(64, 64));
    assert!(extract(&clean_png, b"pw", &params).is_err());
    let clean_jpg = common::to_jpeg(&common::busy(320, 240), 80);
    assert_eq!(extract(&clean_jpg, b"pw", &params), Err(Error::NoMessage));
    // Too small for photo mode.
    let tiny = common::to_png(&common::calm(8, 8));
    assert!(matches!(
        photo::embed(&tiny, "m", b"pw", &params),
        Err(Error::ImageTooSmall(_))
    ));
    // Invalid parameters.
    let bad = PhotoParams {
        coeffs: vec![0],
        ..PhotoParams::default()
    };
    assert!(matches!(
        photo::embed(&clean_png, "m", b"pw", &bad),
        Err(Error::InvalidParameter(_))
    ));
}

#[test]
fn photo_too_large_message() {
    let input = common::to_png(&common::busy(640, 480));
    let params = PhotoParams::default();
    let cap = photo::capacity(&input, &params).unwrap();
    let long = incompressible(cap.message_bytes * 2);
    assert!(matches!(
        photo::embed(&input, &long, b"pw", &params),
        Err(Error::TooLarge { .. })
    ));
}

#[test]
fn photo_capacity_is_reachable() {
    let input = common::to_png(&common::busy(640, 480));
    let params = PhotoParams {
        max_iterations: 2,
        ..PhotoParams::default()
    };
    let cap = photo::capacity(&input, &params).unwrap();
    let msg = incompressible(cap.message_bytes);
    let (out, _) = photo::embed(&input, &msg, b"pw", &params).unwrap();
    assert_eq!(photo::extract(&out, b"pw", &params).unwrap(), msg);
}

/// Pseudo-random printable ASCII that deflate cannot shrink.
fn incompressible(n: usize) -> String {
    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            char::from(b'!' + (x % 94) as u8)
        })
        .collect()
}
