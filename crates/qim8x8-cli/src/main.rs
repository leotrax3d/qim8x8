//! Command line interface for qim8x8.

use clap::{Args, Parser, Subcommand, ValueEnum};
use qim8x8_core::photo::{self, PhotoParams, Reference};
use qim8x8_core::{Mode, analysis, file_mode, jpeg};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use zeroize::Zeroizing;

type Secret = Zeroizing<String>;

/// Hide encrypted text messages in photos.
#[derive(Parser)]
#[command(name = "qim8x8", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, ValueEnum, PartialEq, Eq)]
enum CliMode {
    /// Robust against JPEG recompression (send as photo), JPEG output
    Photo,
    /// Lossless LSB, PNG output (send as document)
    File,
}

/// Parameters of photo mode. Non-default values must be given again on extraction.
#[derive(Args, Clone)]
struct PhotoArgs {
    /// Longest side after scaling (pixels)
    #[arg(long, default_value_t = PhotoParams::default().max_side)]
    max_side: u32,
    /// QIM step size (DCT units)
    #[arg(long, default_value_t = PhotoParams::default().delta)]
    delta: f32,
    /// Zig-zag indices of the coefficients used per 8x8 block
    #[arg(long, value_delimiter = ',', default_values_t = PhotoParams::default().coeffs)]
    coeffs: Vec<usize>,
    /// Minimum repetition of every bit
    #[arg(long, default_value_t = PhotoParams::default().repetition)]
    repetition: usize,
    /// Reed-Solomon parity bytes per codeword
    #[arg(long, default_value_t = PhotoParams::default().ecc_parity)]
    ecc: usize,
    /// Iteration limit of the channel-matching loop
    #[arg(long, default_value_t = PhotoParams::default().max_iterations)]
    iterations: usize,
}

impl PhotoArgs {
    fn params(&self, quality: u8) -> PhotoParams {
        PhotoParams {
            max_side: self.max_side,
            quality,
            delta: self.delta,
            coeffs: self.coeffs.clone(),
            repetition: self.repetition,
            ecc_parity: self.ecc,
            max_iterations: self.iterations,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Hide a message in an image
    Embed {
        #[arg(long, value_enum, default_value = "photo")]
        mode: CliMode,
        #[arg(short, long)]
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Message text
        #[arg(
            short,
            long,
            conflicts_with = "message_file",
            required_unless_present = "message_file"
        )]
        message: Option<String>,
        /// Read the message from a UTF-8 file
        #[arg(long)]
        message_file: Option<PathBuf>,
        /// JPEG quality of the output and of the simulated channel (photo mode)
        #[arg(long, default_value_t = PhotoParams::default().quality)]
        quality: u8,
        #[command(flatten)]
        photo: PhotoArgs,
    },
    /// Read a hidden message
    Extract {
        #[arg(short, long)]
        input: PathBuf,
        #[command(flatten)]
        photo: PhotoArgs,
    },
    /// Show how many characters fit
    Capacity {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(long, value_enum, default_value = "photo")]
        mode: CliMode,
        #[command(flatten)]
        photo: PhotoArgs,
    },
    /// Simulate recompression of an embedded photo and report bit error rates
    Simulate {
        #[arg(short, long)]
        input: PathBuf,
        /// JPEG qualities: "75", "60..90" or "60,75,85"
        #[arg(long, default_value = "60..90")]
        quality: String,
        /// Step for quality ranges
        #[arg(long, default_value_t = 5)]
        step: u8,
        /// Additionally downscale to this longest side (and back up) before decoding
        #[arg(long)]
        resize: Option<u32>,
        #[command(flatten)]
        photo: PhotoArgs,
    },
    /// Compare an embedded photo with the version that came back from a messenger
    Analyze {
        #[arg(long)]
        original: PathBuf,
        #[arg(long)]
        received: PathBuf,
        #[command(flatten)]
        photo: PhotoArgs,
    },
}

fn read_password(confirm: bool) -> Result<Secret, String> {
    if let Ok(p) = std::env::var("QIM8X8_PASSWORD") {
        return Ok(Zeroizing::new(p));
    }
    let p = rpassword::prompt_password("Password: ")
        .map_err(|e| format!("cannot read password: {e}"))?;
    if p.is_empty() {
        return Err("empty password".into());
    }
    if confirm {
        let p2 = rpassword::prompt_password("Repeat password: ")
            .map_err(|e| format!("cannot read password: {e}"))?;
        if p != p2 {
            return Err("passwords do not match".into());
        }
    }
    Ok(Zeroizing::new(p))
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn parse_qualities(s: &str, step: u8) -> Result<Vec<u8>, String> {
    let err = || format!("invalid quality spec '{s}'");
    let num = |t: &str| {
        t.trim()
            .parse::<u8>()
            .ok()
            .filter(|q| (1..=100).contains(q))
            .ok_or_else(err)
    };
    if let Some((a, b)) = s.split_once("..") {
        let (a, b) = (num(a)?, num(b.trim_start_matches('='))?);
        if a > b || step == 0 {
            return Err(err());
        }
        let mut v: Vec<u8> = (a..=b).step_by(step as usize).collect();
        if v.last() != Some(&b) {
            v.push(b);
        }
        Ok(v)
    } else {
        s.split(',').map(num).collect()
    }
}

fn describe_capacity(bytes: usize) -> String {
    format!(
        "{bytes} bytes ≈ {bytes} ASCII characters, ≈ {} with umlauts only, ≈ {} emojis (before compression)",
        bytes / 2,
        bytes / 4
    )
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Command::Embed {
            mode,
            input,
            output,
            message,
            message_file,
            quality,
            photo,
        } => {
            let message = match (message, message_file) {
                (Some(m), _) => m,
                (None, Some(f)) => String::from_utf8(read(&f)?)
                    .map_err(|_| "message file is not UTF-8".to_string())?,
                (None, None) => return Err("no message given".into()),
            };
            let img = read(&input)?;
            let pw = read_password(true)?;
            let out = match mode {
                CliMode::File => {
                    file_mode::embed(&img, &message, pw.as_bytes()).map_err(|e| e.to_string())?
                }
                CliMode::Photo => {
                    let params = photo.params(quality);
                    let (out, r) = photo::embed(&img, &message, pw.as_bytes(), &params)
                        .map_err(|e| e.to_string())?;
                    eprintln!(
                        "{}x{} px, container {} bytes, {} of {} slots used",
                        r.width, r.height, r.container_bytes, r.used_slots, r.total_slots
                    );
                    eprintln!(
                        "channel matching: wrong raw bits per iteration {:?}",
                        r.wrong_bits_per_iteration
                    );
                    eprintln!(
                        "after recompression at q{quality}: raw BER {:.5}, decodable: {}",
                        r.final_raw_ber,
                        if r.verified { "yes" } else { "NO" }
                    );
                    if !r.verified {
                        eprintln!(
                            "warning: message did not survive the simulated channel; try a larger --delta or a shorter message"
                        );
                    }
                    out
                }
            };
            std::fs::write(&output, out).map_err(|e| format!("{}: {e}", output.display()))?;
            eprintln!("written to {}", output.display());
            Ok(())
        }
        Command::Extract { input, photo } => {
            let img = read(&input)?;
            let pw = read_password(false)?;
            let params = photo.params(PhotoParams::default().quality);
            let (mode, msg) =
                qim8x8_core::extract(&img, pw.as_bytes(), &params).map_err(|e| e.to_string())?;
            eprintln!(
                "mode: {}",
                if mode == Mode::File { "file" } else { "photo" }
            );
            println!("{msg}");
            Ok(())
        }
        Command::Capacity { input, mode, photo } => {
            let img = read(&input)?;
            match mode {
                CliMode::File => {
                    let d = photo::load_oriented(&img).map_err(|e| e.to_string())?;
                    println!("{}x{} px", d.width(), d.height());
                    println!(
                        "{}",
                        describe_capacity(file_mode::capacity_bytes(d.width(), d.height()))
                    );
                }
                CliMode::Photo => {
                    let params = photo.params(PhotoParams::default().quality);
                    let c = photo::capacity(&img, &params).map_err(|e| e.to_string())?;
                    println!(
                        "{}x{} px after preprocessing, {} slots",
                        c.width, c.height, c.slots
                    );
                    println!("{}", describe_capacity(c.message_bytes));
                }
            }
            Ok(())
        }
        Command::Simulate {
            input,
            quality,
            step,
            resize,
            photo,
        } => {
            let qualities = parse_qualities(&quality, step)?;
            let img = read(&input)?;
            let pw = read_password(false)?;
            let params = photo.params(PhotoParams::default().quality);
            let reference =
                Reference::new(&img, pw.as_bytes(), &params).map_err(|e| e.to_string())?;
            let (used, total) = reference.slots();
            let (w, h) = reference.dimensions();
            println!(
                "{w}x{h} px, container {} bytes, {used}/{total} slots used",
                reference.container_len()
            );
            let decoded = photo::load_oriented(&img)
                .map_err(|e| e.to_string())?
                .to_rgb8();
            println!("quality  raw BER   sigma   after ECC");
            for q in qualities {
                let rx = photo::simulate_channel(&decoded, q, resize).map_err(|e| e.to_string())?;
                let m = reference.measure(&rx).map_err(|e| e.to_string())?;
                println!(
                    "{q:>7}  {:.5}  {:6.2}   {}",
                    m.raw_ber,
                    m.noise_sigma,
                    if m.success { "ok" } else { "FAILED" }
                );
            }
            Ok(())
        }
        Command::Analyze {
            original,
            received,
            photo,
        } => {
            let orig = read(&original)?;
            let recv = read(&received)?;
            let params = photo.params(PhotoParams::default().quality);
            let rimg = photo::load_oriented(&recv)
                .map_err(|e| e.to_string())?
                .to_rgb8();
            println!("received: {}x{} px", rimg.width(), rimg.height());
            let mut est_quality = None;
            if jpeg::is_jpeg(&recv) {
                let tables = jpeg::quant_tables(&recv).map_err(|e| e.to_string())?;
                for t in &tables {
                    println!("quantisation table {} (zig-zag order):", t.id);
                    for row in t.values.chunks(16) {
                        println!(
                            "  {}",
                            row.iter()
                                .map(|v| format!("{v:3}"))
                                .collect::<Vec<_>>()
                                .join(" ")
                        );
                    }
                }
                if let Some(t) = tables.iter().find(|t| t.id == 0).or(tables.first()) {
                    let q = jpeg::estimate_quality(t);
                    println!("estimated JPEG quality (IJG scale): {q}");
                    est_quality = Some(q);
                }
            } else {
                println!("received file is not a JPEG");
            }
            let pw = read_password(false)?;
            let reference =
                Reference::new(&orig, pw.as_bytes(), &params).map_err(|e| e.to_string())?;
            let (w, h) = reference.dimensions();
            println!("original: {w}x{h} px");
            if rimg.dimensions() != (w, h) {
                println!(
                    "resolution changed: the messenger rescaled the image; use a smaller --max-side when embedding"
                );
                return Ok(());
            }
            let m = reference.measure(&rimg).map_err(|e| e.to_string())?;
            println!("raw bit error rate: {:.5}", m.raw_ber);
            println!("coefficient noise sigma: {:.2}", m.noise_sigma);
            println!(
                "message recovered: {}",
                if m.success { "yes" } else { "no" }
            );
            let sigma = if m.raw_ber > 0.0 {
                analysis::sigma_from_ber(params.delta as f64, m.raw_ber)
            } else {
                m.noise_sigma
            };
            let s = analysis::suggest(sigma, &params, est_quality);
            println!(
                "suggestion (model sigma {:.2}, target codeword failure < {:e}):",
                s.sigma,
                analysis::TARGET_FAILURE
            );
            match s.repetition_at_current_delta {
                Some(r) => println!("  at --delta {}: --repetition {r}", params.delta),
                None => println!(
                    "  at --delta {}: no repetition up to 64 is enough",
                    params.delta
                ),
            }
            match s.delta_at_current_repetition {
                Some(d) => println!("  at --repetition {}: --delta {d}", params.repetition),
                None => println!(
                    "  at --repetition {}: no delta up to 56 is enough",
                    params.repetition
                ),
            }
            if let Some(q) = s.quality {
                println!("  embed with --quality {q} to match the channel");
            }
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_specs() {
        assert_eq!(parse_qualities("60..90", 10).unwrap(), vec![60, 70, 80, 90]);
        assert_eq!(parse_qualities("60..72", 5).unwrap(), vec![60, 65, 70, 72]);
        assert_eq!(parse_qualities("75", 5).unwrap(), vec![75]);
        assert_eq!(parse_qualities("70,85", 5).unwrap(), vec![70, 85]);
        assert!(parse_qualities("90..60", 5).is_err());
        assert!(parse_qualities("abc", 5).is_err());
        assert!(parse_qualities("0", 5).is_err());
    }

    #[test]
    fn cli_definition() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
