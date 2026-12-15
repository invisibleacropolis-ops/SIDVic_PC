use sidv_cli::golden::repo_root;
use sidv_cli::measure::measure;
use sidv_cli::render::render;
use sidv_cli::script::{Variant, parse};

fn render_script(name: &str, variant: Option<&str>) -> (u32, Vec<i16>) {
    let src = std::fs::read_to_string(repo_root().join("tests/scripts").join(name)).unwrap();
    let mut s = parse(&src).unwrap();
    if let Some(v) = variant {
        s.variant = Variant::parse(v).unwrap();
    }
    (s.rate, render(&s))
}

#[test]
fn sine_peak() {
    let rate = 48_000;
    let x: Vec<i16> = (0..2 * rate)
        .map(|i| (10_000.0 * (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / rate as f64).sin()).round() as i16)
        .collect();
    let m = measure(rate, &x);
    assert_eq!(m.samples, x.len());
    assert_eq!(m.peak, 10_000);
    assert!((m.peaks[0].hz - 1000.0).abs() < 0.5, "{:?}", m.peaks[0]);
    assert!((m.rms - 7071.0).abs() < 50.0, "rms {}", m.rms);
    assert!(m.dc.abs() < 1.0);
    assert!(m.peaks.len() <= 8);
}

#[test]
fn tri_frequency_pal() {
    let (rate, x) = render_script("check_freq_pal.sidw", None);
    let expected = 0x1cd6 as f64 * 985_248.0 / 16_777_216.0;
    let m = measure(rate, &x);
    assert!((m.peaks[0].hz - expected).abs() < 1.0, "got {:.2} Hz, expected {expected:.2}", m.peaks[0].hz);
}

#[test]
fn tri_frequency_ntsc() {
    let (rate, x) = render_script("check_freq_ntsc.sidw", None);
    let expected = 0x1cd6 as f64 * 1_022_727.0 / 16_777_216.0;
    let m = measure(rate, &x);
    assert!((m.peaks[0].hz - expected).abs() < 1.0, "got {:.2} Hz, expected {expected:.2}", m.peaks[0].hz);
}

/// The 6581's mixer DC offset makes volume-register writes loud (the classic "digi"
/// trick); on the 8580 they are much quieter. libresidfp (tuned on real chips)
/// puts the 8580 about 15 dB below the 6581 for a bare $D418 square wave; we match
/// it within 1 dB (tools/residfp-oracle `digi`).
#[test]
fn digi_6581_louder_than_8580() {
    let (r1, a) = render_script("volume_digi.sidw", Some("6581-ekv"));
    let (r2, b) = render_script("volume_digi.sidw", Some("8580"));
    let (ma, mb) = (measure(r1, &a), measure(r2, &b));
    assert!(ma.rms > 4.0 * mb.rms, "6581 rms {}, 8580 rms {}", ma.rms, mb.rms);
}
