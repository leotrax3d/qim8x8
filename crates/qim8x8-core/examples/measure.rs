//! Parameter sweep on synthetic images: raw BER and decoding success after
//! recompression. Run with `cargo run --release --example measure`.

#[path = "../tests/common/mod.rs"]
mod common;

use qim8x8_core::photo::{self, PhotoParams, Reference};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (w, h) = (1600, 1200);
    let images = [
        ("calm", common::calm(w, h)),
        ("busy", common::busy(w, h)),
        ("mixed", common::mixed(w, h)),
    ];
    let msg = args.get(1).cloned().unwrap_or_else(|| {
        "Treffen morgen um 18 Uhr am Bahnhof. Bring die Unterlagen mit! 🚆".repeat(2)
    });
    let configs: Vec<(f32, Vec<usize>)> = vec![
        (16.0, vec![4, 5]),
        (24.0, vec![4, 5]),
        (28.0, vec![4, 5]),
        (32.0, vec![4, 5]),
        (28.0, vec![3, 4]),
    ];
    for (delta, coeffs) in configs {
        for iters in [0usize, 10] {
            let params = PhotoParams {
                delta,
                coeffs: coeffs.clone(),
                max_iterations: iters,
                ..PhotoParams::default()
            };
            let cap = photo::capacity_for_size(w, h, &params).unwrap();
            for (name, img) in &images {
                let input = common::to_png(img);
                let (out, rep) = photo::embed(&input, &msg, b"pw", &params).unwrap();
                let reference = Reference::new(&out, b"pw", &params).unwrap();
                let decoded = qim8x8_core::jpeg::decode(&out).unwrap();
                let mut line = format!(
                    "d={delta:>4} c={coeffs:?} it={iters:>2} {name:<5} cap={:>4}B psnr={:5.1} wrong={:?} |",
                    cap.message_bytes,
                    psnr(img, &decoded),
                    rep.wrong_bits_per_iteration
                );
                for q in [60u8, 70, 75, 85, 95] {
                    let rx = photo::simulate_channel(&decoded, q, None).unwrap();
                    let m = reference.measure(&rx).unwrap();
                    line += &format!(
                        " q{q}:{:.4}{}",
                        m.raw_ber,
                        if m.success { "+" } else { "-" }
                    );
                }
                println!("{line}");
            }
        }
    }
}

fn psnr(a: &image::RgbImage, b: &image::RgbImage) -> f64 {
    let mut se = 0f64;
    for (p, q) in a.pixels().zip(b.pixels()) {
        for c in 0..3 {
            se += (p[c] as f64 - q[c] as f64).powi(2);
        }
    }
    let mse = se / (a.width() * a.height() * 3) as f64;
    10.0 * (255.0f64 * 255.0 / mse).log10()
}
