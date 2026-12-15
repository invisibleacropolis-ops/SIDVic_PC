//! The live SID clock (Phase 4, D2): the chip's phi2 moves while it plays, the
//! output sample rate does not.

use sidv_core::{ChipConfig, ChipModel, FilterModel, Sid};

const RATE: u32 = 48_000;
const PAL: f64 = 985_248.0;

fn chip(model: ChipModel) -> Sid {
    let mut cfg = ChipConfig::new(model);
    cfg.sample_freq = RATE;
    cfg.filter_model = FilterModel::Ekv;
    sidv_core::prepare_reconstruction(&cfg);
    Sid::from_chip_config(&cfg)
}

/// Voice 1 at frequency register `freq`, waveform `wave`, full envelope; filter
/// routing `res_filt`, mode/volume `mode_vol`, cutoff `cutoff`.
fn play(sid: &mut Sid, freq: u16, wave: u8, res_filt: u8, mode_vol: u8, cutoff: u16) {
    for (r, v) in [
        (0x00, freq as u8),
        (0x01, (freq >> 8) as u8),
        (0x02, 0x00),
        (0x03, 0x08),
        (0x05, 0x00),
        (0x06, 0xf0),
        (0x15, (cutoff & 7) as u8),
        (0x16, (cutoff >> 3) as u8),
        (0x17, res_filt),
        (0x18, mode_vol),
        (0x04, wave | 1),
    ] {
        sid.write(r, v);
    }
}

fn frames(sid: &mut Sid, n: usize) -> Vec<f64> {
    let mut out = vec![0i16; n];
    let mut done = 0;
    while done < n {
        done += sid.sample_frames(&mut out[done..], 1);
    }
    out.into_iter().map(f64::from).collect()
}

fn detrend(x: &[f64]) -> Vec<f64> {
    let m = x.iter().sum::<f64>() / x.len() as f64;
    x.iter().map(|v| v - m).collect()
}

fn rms(x: &[f64]) -> f64 {
    let x = detrend(x);
    (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
}

/// Frequency of the strongest component between `lo` and `hi` (0.1% steps).
fn peak(x: &[f64], lo: f64, hi: f64) -> f64 {
    let mut f = lo;
    let mut best = (f64::MIN, lo);
    while f <= hi {
        let l = level_db(x, f);
        if l > best.0 {
            best = (l, f);
        }
        f *= 1.001;
    }
    best.1
}

/// Amplitude of the component at `hz` (dB).
fn level_db(x: &[f64], hz: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * hz / f64::from(RATE);
    let (mut re, mut im) = (0.0, 0.0);
    for (t, v) in x.iter().enumerate() {
        re += v * (w * t as f64).cos();
        im += v * (w * t as f64).sin();
    }
    20.0 * (2.0 * (re * re + im * im).sqrt() / x.len() as f64)
        .max(1e-9)
        .log10()
}

fn reg(hz: f64) -> u16 {
    (hz * 16_777_216.0 / PAL).round() as u16
}

#[test]
fn a_live_clock_transposes_and_keeps_the_output_rate() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = chip(model);
        play(&mut sid, reg(500.0), 0x10, 0, 0x0f, 0);
        frames(&mut sid, RATE as usize / 5);
        for (bend, want) in [
            (1.0, 500.0),
            (2.0, 1000.0),
            (0.5, 250.0),
            (4.0, 2000.0),
            (0.25, 125.0),
            (1.0, 500.0),
        ] {
            sid.set_live_clock(bend);
            frames(&mut sid, RATE as usize / 20);
            // One second of output is one second of audio at any clock.
            let x = frames(&mut sid, RATE as usize);
            let f = peak(&x, want * 0.8, want * 1.25);
            assert!(
                (f / want - 1.0).abs() < 0.005,
                "{model:?} at {bend}x: {f:.1} Hz, want {want}"
            );
        }
    }
}

/// A chip whose clock is moved live sounds like one configured at that clock: the
/// filter keeps its cutoff in Hz either way.
#[test]
fn live_and_configured_clocks_sound_the_same() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for bend in [0.5, 2.0] {
            // A 1.6 kHz pulse into the low-pass at $300, retuned for the clock.
            let freq = (1600.0 * 16_777_216.0 / (PAL * bend)).round() as u16;
            let mut live = chip(model);
            live.set_live_clock(bend);
            play(&mut live, freq, 0x40, 0xf1, 0x1f, 0x300);
            frames(&mut live, RATE as usize / 2);
            let a = frames(&mut live, RATE as usize / 2);

            let mut cfg = ChipConfig::new(model);
            cfg.sample_freq = RATE;
            cfg.filter_model = FilterModel::Ekv;
            cfg.circuit.clock_bend = bend;
            let mut fixed = Sid::from_chip_config(&cfg);
            play(&mut fixed, freq, 0x40, 0xf1, 0x1f, 0x300);
            frames(&mut fixed, RATE as usize / 2);
            let b = frames(&mut fixed, RATE as usize / 2);
            let d = 20.0 * (rms(&a) / rms(&b)).log10();
            assert!(
                d.abs() < 0.3,
                "{model:?} {bend}x: live vs configured {d:.2} dB"
            );
            assert!((peak(&a, 1200.0, 2000.0) / peak(&b, 1200.0, 2000.0) - 1.0).abs() < 0.005);
        }
    }
}

/// Sweeping the clock does not click: the largest step between samples stays
/// near what the fastest steady pitch in the sweep produces.
#[test]
fn a_clock_sweep_is_continuous() {
    let mut sid = chip(ChipModel::Mos8580);
    play(&mut sid, reg(300.0), 0x10, 0, 0x0f, 0);
    frames(&mut sid, RATE as usize / 5);
    let steady = |sid: &mut Sid, bend: f64| {
        sid.set_live_clock(bend);
        frames(sid, RATE as usize / 20);
        let x = frames(sid, RATE as usize / 10);
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f64::max)
    };
    let fastest = steady(&mut sid, 3.0);
    sid.set_live_clock(1.0);
    frames(&mut sid, RATE as usize / 20);
    // 0.5x -> 3x and back in 1 ms steps (a 1 s sweep).
    let mut worst = 0.0f64;
    let mut prev = None::<f64>;
    for i in 0..1000 {
        let t = i as f64 / 1000.0;
        let bend = 0.5 * 6f64.powf(1.0 - (2.0 * t - 1.0).abs());
        sid.set_live_clock(bend);
        for v in frames(&mut sid, RATE as usize / 1000) {
            if let Some(p) = prev {
                worst = worst.max((v - p).abs());
            }
            prev = Some(v);
        }
    }
    assert!(
        worst < fastest * 1.2,
        "sweep step {worst:.0} vs steady 3x step {fastest:.0}"
    );
}

/// At a very slow clock the chip's DAC holds each value for a whole cycle, so a
/// tone comes with images at clock -+ f, attenuated as by a sample-and-hold:
/// sinc(image / clock) / sinc(f / clock), followed by the actual board poles.
/// At 1/64x PAL is 15.4 kHz and the oscillator tops out near 60 Hz.
#[test]
fn a_slow_clock_keeps_the_real_staircase() {
    let bend = 1.0 / 64.0;
    let mut sid = chip(ChipModel::Mos8580);
    sid.set_live_clock(bend);
    play(&mut sid, 30_000, 0x10, 0, 0x0f, 0);
    frames(&mut sid, RATE as usize / 2);
    let x = frames(&mut sid, RATE as usize);
    // Actual physical digital clock and tone; no old 16.16 rate approximation.
    let clock = PAL * bend;
    let f = 30_000.0 * clock / 16_777_216.0;
    let sinc = |hz: f64| {
        let a = std::f64::consts::PI * hz / clock;
        (a.sin() / a).abs()
    };
    // Independent small-signal calculation for the declared reduced board.
    // Omitting its ~15.9 kHz pole incorrectly expects unattenuated images at
    // 15.4 kHz. This is a circuit-model check, not a hardware capture oracle.
    let board = sid.chip_config().ext_filter;
    let ie = (4.75 - 0.65) / (1000.0 + board.r_base / 200.0);
    let rout = 0.026 / ie + board.r_base / 200.0;
    let rf = 2200.0 + 1.0 / (1.0 / 10000.0 + 1.0 / 47000.0 + 1.0 / 8200.0);
    let load = if board.modulator {
        1.0 / (1.0 / board.load_ohms + 1.0 / rf)
    } else {
        board.load_ohms
    };
    let transfer = |hz: f64| {
        let omega = std::f64::consts::TAU * hz;
        let hp = omega * (load + rout) * board.c_out;
        let lp = omega * board.r_base * board.c_lp;
        hp / (1.0 + hp * hp).sqrt() / (1.0 + lp * lp).sqrt()
    };
    for image in [clock - f, clock + f] {
        let got = level_db(&x, image) - level_db(&x, f);
        let want = 20.0 * (sinc(image) / sinc(f) * transfer(image) / transfer(f)).log10();
        println!("physical image {image:.6} Hz: {got:.6} dB, held DAC plus board {want:.6} dB");
        assert!(
            (got - want).abs() < 1.0,
            "image at {image:.0} Hz: {got:.1} dB, declared circuit says {want:.1} dB"
        );
    }
}
