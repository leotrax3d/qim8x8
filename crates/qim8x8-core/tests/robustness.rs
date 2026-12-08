//! Embed, recompress as JPEG at quality 70/75/85, extract.

mod common;

use qim8x8_core::{PhotoParams, jpeg, photo};

#[test]
fn survives_jpeg_recompression() {
    let params = PhotoParams {
        max_side: 800,
        ..PhotoParams::default()
    };
    let msg = "Treffen morgen 18 Uhr am Bahnhof, Gleis 3. Grüße! 🚆";
    let images = [
        ("calm", common::calm(800, 600)),
        ("busy", common::busy(800, 600)),
        ("mixed", common::mixed(640, 480)),
    ];
    for (name, img) in images {
        let input = common::to_jpeg(&img, 95);
        let (out, report) = photo::embed(&input, msg, b"hunter2", &params).unwrap();
        assert!(report.verified, "{name}: {report:?}");
        let reference = photo::Reference::new(&out, b"hunter2", &params).unwrap();
        for q in [70u8, 75, 85] {
            let received = jpeg::encode(&jpeg::decode(&out).unwrap(), q).unwrap();
            let m = reference
                .measure(&jpeg::decode(&received).unwrap())
                .unwrap();
            eprintln!("{name} q{q}: raw BER {:.4}", m.raw_ber);
            assert_eq!(
                photo::extract(&received, b"hunter2", &params).as_deref(),
                Ok(msg),
                "{name} q{q}"
            );
        }
    }
}

#[test]
fn survives_double_recompression() {
    let params = PhotoParams {
        max_side: 640,
        ..PhotoParams::default()
    };
    let input = common::to_png(&common::mixed(640, 480));
    let (out, _) = photo::embed(&input, "zweimal", b"pw", &params).unwrap();
    let once = jpeg::encode(&jpeg::decode(&out).unwrap(), 80).unwrap();
    let twice = jpeg::encode(&jpeg::decode(&once).unwrap(), 72).unwrap();
    assert_eq!(photo::extract(&twice, b"pw", &params).unwrap(), "zweimal");
}
