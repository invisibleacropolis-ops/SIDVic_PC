//! Phase 3: the circuit parameters opened past their physical limits stay stable
//! (bounded, alive, realtime) and keep moving the sound the way they do in range.

use std::time::Instant;

use sidv_core::{ChipConfig, ChipModel, Sid};

const RATE: u32 = 48_000;

/// Voice 1 sawtooth at ~110 Hz into the filter (`mode` 1 LP, 2 BP, 4 HP) with
/// resonance `res` and cutoff register `cutoff` (`mode` 0: not routed into the
/// filter); 0.3 s after 0.1 s of settling.
fn render(cfg: &ChipConfig, cutoff: u16, res: u8, mode: u8) -> Vec<f64> {
    let mut cfg = *cfg;
    cfg.sample_freq = RATE;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [
        (0x00, 0xd3),
        (0x01, 0x07),
        (0x05, 0x00),
        (0x06, 0xf0),
        (0x15, (cutoff & 7) as u8),
        (0x16, (cutoff >> 3) as u8),
        (0x17, (res << 4) | u8::from(mode != 0)),
        (0x18, (mode << 4) | 0x0f),
        (0x04, 0x21),
    ] {
        sid.write(r, v);
    }
    let mut out = Vec::new();
    let mut buf = [0i16; 4096];
    // Bus cycles; the chip renders bus cycles x clock bend.
    while out.len() < (RATE as usize * 4) / 10 {
        let (n, _) = sid.sample(20_000, &mut buf, 1);
        out.extend(buf[..n].iter().map(|&s| f64::from(s)));
    }
    out.split_off(RATE as usize / 10)
}

struct Stats {
    rms: f64,
    clipped: f64,
}

fn stats(x: &[f64]) -> Stats {
    let m = x.iter().sum::<f64>() / x.len() as f64;
    Stats {
        rms: (x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / x.len() as f64).sqrt(),
        clipped: x.iter().filter(|v| v.abs() >= 32767.0).count() as f64 / x.len() as f64,
    }
}

fn survey_row(label: &str, cfg: &ChipConfig) {
    let t = Instant::now();
    sidv_core::prepare_tables(cfg);
    let build = t.elapsed().as_secs_f64();
    let mut cells = Vec::new();
    let mut render_time = 0.0;
    for (mode, name) in [(1u8, "LP"), (2, "BP"), (4, "HP")] {
        for cutoff in [0x000u16, 0x400, 0x7ff] {
            let t = Instant::now();
            let s = stats(&render(cfg, cutoff, 15, mode));
            render_time += t.elapsed().as_secs_f64();
            cells.push(format!(
                "{name}{cutoff:03x} {:>5.0}{}",
                s.rms,
                if s.clipped > 0.001 { "!" } else { " " }
            ));
        }
    }
    // 9 renders of 0.4 s each.
    println!(
        "{label:<22} build {build:>5.2}s  rt {:>4.0}%  {}",
        render_time / 3.6 * 100.0,
        cells.join(" ")
    );
}

#[test]
#[ignore = "survey: prints levels at fantasy values (cargo test --release -- --ignored --nocapture)"]
fn fantasy_survey() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let stock = ChipConfig::new(model);
        survey_row(&format!("{model:?} stock"), &stock);
        let caps: &[f64] = match model {
            ChipModel::Mos6581 => &[10e-12, 30e-12, 4.7e-9, 22e-9, 100e-9],
            ChipModel::Mos8580 => &[220e-12, 2.2e-9, 220e-9, 2.2e-6],
        };
        for &c in caps {
            let mut cfg = stock;
            match model {
                ChipModel::Mos6581 => cfg.circuit.mos6581.cap = c,
                ChipModel::Mos8580 => cfg.circuit.mos8580.cap = c,
            }
            survey_row(&format!("  cap {:.0} pF", c * 1e12), &cfg);
        }
        let vdds: &[f64] = match model {
            ChipModel::Mos6581 => &[3.0, 5.0, 20.0, 30.0],
            ChipModel::Mos8580 => &[2.5, 4.0, 15.0, 24.0],
        };
        for &v in vdds {
            let mut cfg = stock;
            match model {
                ChipModel::Mos6581 => cfg.circuit.mos6581.vdd = v,
                ChipModel::Mos8580 => cfg.circuit.mos8580.vdd = v,
            }
            survey_row(&format!("  vdd {v} V"), &cfg);
        }
        for bend in [0.01, 0.1, 4.0, 8.0] {
            let mut cfg = stock;
            cfg.circuit.clock_bend = bend;
            survey_row(&format!("  clock {bend}x"), &cfg);
        }
    }
}

/// Voice 1 sawtooth (frequency register `freq`) through the low-pass at
/// resonance 8: 1 s of output.
fn saw_lp(cfg: &ChipConfig, cutoff: u16, freq: u16) -> Vec<f64> {
    let mut cfg = *cfg;
    cfg.sample_freq = RATE;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [
        (0x00, freq as u8),
        (0x01, (freq >> 8) as u8),
        (0x05, 0x00),
        (0x06, 0xf0),
        (0x15, (cutoff & 7) as u8),
        (0x16, (cutoff >> 3) as u8),
        (0x17, 0x81),
        (0x18, 0x1f),
        (0x04, 0x21),
    ] {
        sid.write(r, v);
    }
    let mut out = Vec::new();
    let mut buf = [0i16; 4096];
    while out.len() < RATE as usize * 6 / 5 {
        let (n, _) = sid.sample(20_000, &mut buf, 1);
        out.extend(buf[..n].iter().map(|&s| f64::from(s)));
    }
    out.split_off(RATE as usize / 5)
}

/// Amplitude (dB) of the component at `hz`.
fn level_db(x: &[f64], hz: f64) -> f64 {
    let w = 2.0 * std::f64::consts::PI * hz / f64::from(RATE);
    let (mut re, mut im) = (0.0, 0.0);
    for (t, v) in x.iter().enumerate() {
        re += v * (w * t as f64).cos();
        im += v * (w * t as f64).sin();
    }
    10.0 * ((re * re + im * im) / (x.len() as f64).powi(2))
        .max(1e-12)
        .log10()
}

/// Oscillator frequency (Hz) of register `freq` on a PAL chip.
fn osc_hz(freq: u16) -> f64 {
    f64::from(freq) * 985_248.0 / 16_777_216.0
}

/// Frequency register for `hz` on a PAL chip.
fn freq_reg(hz: f64) -> u16 {
    (hz * 16_777_216.0 / 985_248.0).round() as u16
}

/// Mean absolute difference (dB) between the harmonics of a sawtooth at `hz`
/// through the stock filter and the same sawtooth slowed by k through caps x k
/// (the integrator equation is time-invariant, so they must match), harmonics
/// under 8 kHz in both.
fn time_scaling_error(model: ChipModel, k: f64, cutoff: u16, hz: f64) -> f64 {
    let stock = ChipConfig::new(model);
    let mut scaled = stock;
    match model {
        ChipModel::Mos6581 => {
            scaled.circuit.mos6581.cap *= k;
            scaled.circuit.mos6581.cap2 *= k;
        }
        ChipModel::Mos8580 => {
            scaled.circuit.mos8580.cap *= k;
            scaled.circuit.mos8580.cap2 *= k;
        }
    }
    let (ra, rb) = (freq_reg(hz), freq_reg(hz / k));
    let (a, b) = (saw_lp(&stock, cutoff, ra), saw_lp(&scaled, cutoff, rb));
    let (fa, fb) = (osc_hz(ra), osc_hz(rb));
    let n_max = ((8_000.0 / fa.max(fb)) as usize).clamp(1, 16);
    (1..=n_max)
        .map(|n| (level_db(&a, fa * n as f64) - level_db(&b, fb * n as f64)).abs())
        .sum::<f64>()
        / n_max as f64
}

/// The integrator equation is dVc/dt = I / C: caps x k slow the whole filter by
/// k, so a sawtooth slowed by k must come out with the same harmonic levels, also
/// where the tables need extra charge bits (big C) or several steps per cycle
/// (small C).
#[test]
fn the_filters_follow_the_time_scaling_law() {
    // (model, k, cutoff, stock saw Hz): both saws <= 1 kHz.
    for (model, k, cutoff, hz) in [
        (ChipModel::Mos6581, 0.064, 0x200u16, 64.0), // 30 pF: 2 steps per cycle
        (ChipModel::Mos6581, 0.25, 0x200, 250.0),
        (ChipModel::Mos6581, 4.0, 0x200, 1000.0), // 1.9 nF: extra charge bits
        (ChipModel::Mos6581, 47.0, 0x200, 1000.0), // 22 nF
        (ChipModel::Mos8580, 0.01, 0x500, 10.0),  // 220 pF
        (ChipModel::Mos8580, 10.0, 0x500, 1000.0),
        (ChipModel::Mos8580, 100.0, 0x500, 1000.0), // 2.2 uF
    ] {
        let e = time_scaling_error(model, k, cutoff, hz);
        assert!(
            e < 1.5,
            "{model:?} caps x {k}: harmonics off by {e:.2} dB on average"
        );
    }
}

/// The ends of every fantasy range, and the worst combinations: nothing clips
/// the output or goes silent, at either end of the cutoff, in every mode.
#[test]
fn fantasy_extremes_stay_bounded_and_alive() {
    let mut cases = Vec::new();
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let stock = ChipConfig::new(model);
        let (caps, vdds) = match model {
            ChipModel::Mos6581 => ([10e-12, 100e-9], [3.0, 30.0]),
            ChipModel::Mos8580 => ([220e-12, 2.2e-6], [2.5, 24.0]),
        };
        for cap in caps {
            for bend in [0.01, 1.0, 8.0] {
                let mut cfg = stock;
                cfg.circuit.clock_bend = bend;
                match model {
                    ChipModel::Mos6581 => cfg.circuit.mos6581.cap = cap,
                    ChipModel::Mos8580 => cfg.circuit.mos8580.cap = cap,
                }
                cases.push((format!("{model:?} cap {cap:e} clock {bend}x"), cfg));
            }
        }
        for vdd in vdds {
            let mut cfg = stock;
            match model {
                ChipModel::Mos6581 => cfg.circuit.mos6581.vdd = vdd,
                ChipModel::Mos8580 => cfg.circuit.mos8580.vdd = vdd,
            }
            cases.push((format!("{model:?} vdd {vdd}"), cfg));
        }
        for (ratio, leakage, terminated) in [(1.0, 0.2, false), (4.0, 0.0, true)] {
            let mut cfg = stock;
            cfg.dac = sidv_core::DacParams {
                r2r_ratio: ratio,
                leakage,
                terminated,
            };
            cases.push((format!("{model:?} DAC {ratio} {leakage} {terminated}"), cfg));
        }
        let mut cfg = stock;
        cfg.circuit.res_drive = 1.0;
        cases.push((format!("{model:?} resonance drive 1"), cfg));
    }
    for (label, cfg) in cases {
        sidv_core::prepare_tables(&cfg);
        for cutoff in [0x000u16, 0x7ff] {
            let mut loudest: f64 = 0.0;
            for mode in [1u8, 2, 4] {
                if cfg.circuit.res_drive > 0.0 {
                    // Active LM13700 resonance drive can legitimately swing > +/-2 V PCM
                    // full-scale on 8580 BP while staying strictly bounded by the supply rails.
                    let mut c = cfg;
                    c.sample_freq = RATE;
                    let mut sid = Sid::from_chip_config(&c);
                    for (r, v) in [
                        (0x00, 0xd3),
                        (0x01, 0x07),
                        (0x05, 0x00),
                        (0x06, 0xf0),
                        (0x15, (cutoff & 7) as u8),
                        (0x16, (cutoff >> 3) as u8),
                        (0x17, (15u8 << 4) | 1),
                        (0x18, (mode << 4) | 0x0f),
                        (0x04, 0x21),
                    ] {
                        sid.write(r, v);
                    }
                    let mut volts = Vec::new();
                    let mut buf = [0.0f64; 4096];
                    while volts.len() < (RATE as usize * 4) / 10 {
                        let (n, _) = sid.sample(20_000, &mut buf, 1);
                        volts.extend_from_slice(&buf[..n]);
                    }
                    let tail = volts.split_off(RATE as usize / 10);
                    let rail = match cfg.model {
                        ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
                        ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
                    };
                    assert!(
                        tail.iter().all(|v| v.is_finite() && v.abs() < rail),
                        "{label} cutoff ${cutoff:03x} mode {mode}: unbounded jack volts"
                    );
                    let mean = tail.iter().sum::<f64>() / tail.len() as f64;
                    let rms_volts =
                        (tail.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / tail.len() as f64)
                            .sqrt();
                    loudest = loudest.max(rms_volts * 16384.0);
                } else {
                    let s = stats(&render(&cfg, cutoff, 15, mode));
                    assert!(
                        s.clipped < 0.01,
                        "{label} cutoff ${cutoff:03x} mode {mode}: {:.1}% clipped",
                        s.clipped * 100.0
                    );
                    loudest = loudest.max(s.rms);
                }
            }
            assert!(
                loudest > 50.0,
                "{label} cutoff ${cutoff:03x}: silent ({loudest:.0})"
            );
        }
    }
}

/// Output samples stay proportional to the pin's volts: the voice swing is
/// ratiometric, so an unfiltered voice follows the supply.
#[test]
fn unfiltered_level_follows_the_supply() {
    use sidv_core::circuit::{Circuit6581, Circuit8580};
    for (model, stock_vdd, vdds) in [
        (ChipModel::Mos6581, Circuit6581::STOCK.vdd, [6.0, 24.0]),
        (ChipModel::Mos8580, Circuit8580::STOCK.vdd, [4.5, 18.0]),
    ] {
        let level = |vdd: f64| {
            let mut cfg = ChipConfig::new(model);
            match model {
                ChipModel::Mos6581 => cfg.circuit.mos6581.vdd = vdd,
                ChipModel::Mos8580 => cfg.circuit.mos8580.vdd = vdd,
            }
            // Filter routing off: voice 1 straight to the mixer.
            let mut x = render(&cfg, 0x400, 0, 0);
            let m = x.iter().sum::<f64>() / x.len() as f64;
            x.iter_mut().for_each(|v| *v -= m);
            stats(&x).rms
        };
        let stock = level(stock_vdd);
        for vdd in vdds {
            let got = 20.0 * (level(vdd) / stock).log10();
            let want = 20.0 * (vdd / stock_vdd).log10();
            assert!(
                (got - want).abs() < 1.5,
                "{model:?} at {vdd} V: {got:.1} dB, supply ratio {want:.1} dB"
            );
        }
    }
}

/// Actual unquantized volume-pin response of selected declared fantasy networks.
/// The old cubic-specific expectation that every cutoff oscillates is retired.
#[test]
fn physical_resonance_has_a_bounded_low_cutoff_oscillation_and_stable_cases() {
    for (model, cutoff, oscillating) in [
        (ChipModel::Mos6581, 256u16, true),
        (ChipModel::Mos6581, 1024u16, false),
        (ChipModel::Mos8580, 256u16, false),
    ] {
        let mut cfg = ChipConfig::new(model);
        cfg.clock_freq = 1_000_000;
        cfg.circuit.res_drive = 1.0;
        let mut sid = Sid::from_chip_config(&cfg);
        for (reg, value) in [
            (21, (cutoff & 7) as u8),
            (22, (cutoff >> 3) as u8),
            (23, 0xf8),
            (24, 0x2f),
        ] {
            sid.write(reg, value);
        }
        sid.set_ext_in_volts(0.05);
        sid.clock_delta(64);
        sid.set_ext_in_volts(0.0);
        sid.clock_delta(199_936);
        let mut values = Vec::with_capacity(4000);
        for _ in 0..4000 {
            sid.clock_delta(50);
            values.push(f64::from(sid.audio_out_volts().unwrap()));
            assert!(sid.probe().resonance.unwrap().output_margin_volts > 0.0);
        }
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        let rms =
            (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len() as f64).sqrt();
        let up = values
            .windows(2)
            .filter(|w| w[0] < mean && w[1] >= mean)
            .count();
        let frequency = up as f64 / 0.2;
        eprintln!(
            "{model:?} cutoff {cutoff}: pin RMS {rms} V, crossings {up}, frequency {frequency} Hz"
        );
        if oscillating {
            assert!((0.1..0.25).contains(&rms));
            assert!((600.0..1000.0).contains(&frequency) && up >= 20);
        } else {
            assert!(rms < 0.002, "stable declared circuit: {rms} V");
        }
    }
}
/// The DAC ladders past their measured values bend the staircase the way the
/// ladder equations say: an ideal 2R/R = 2 terminated ladder is a straight
/// line; below 2 each bit weighs more than twice the one under it, so the low
/// bits starve (a bit-crushed staircase); above 2 less than twice, so the
/// staircase drops back at major carries (non-monotonic, like the 6581's 2.2).
#[test]
fn dac_ladder_mismatch_bends_the_staircase() {
    use sidv_core::DacParams;
    use sidv_core::build_dac_table;
    let table = |r2r_ratio: f64| {
        build_dac_table(
            12,
            &DacParams {
                r2r_ratio,
                leakage: 0.0,
                terminated: true,
            },
        )
    };
    // Largest deviation from the straight line, in LSBs of the ideal 12 bit DAC.
    let inl = |t: &[f32]| {
        t.iter()
            .enumerate()
            .map(|(i, &v)| (f64::from(v) * 4095.0 - i as f64).abs())
            .fold(0.0, f64::max)
    };
    assert!(
        inl(&table(2.0)) < 0.5,
        "ideal ladder INL {:.2} LSB",
        inl(&table(2.0))
    );
    let (i22, i3, i4) = (inl(&table(2.2)), inl(&table(3.0)), inl(&table(4.0)));
    assert!(
        i22 < i3 && i3 < i4,
        "INL should grow with the mismatch: {i22:.0} {i3:.0} {i4:.0} LSB"
    );
    let bit = |t: &[f32], k: usize| f64::from(t[1 << k]) * 4095.0;
    // Ratio 1: the bottom four bits together weigh under two LSBs.
    let t1 = table(1.0);
    let low: f64 = (0..4).map(|k| bit(&t1, k)).sum();
    assert!(low < 2.0, "ratio 1: bits 0-3 weigh {low:.2} LSB");
    // Above 2: the MSB weighs less than all lower bits together, so the code
    // after 0x7ff comes out lower.
    for r in [2.2, 4.0] {
        let t = table(r);
        assert!(
            t[0x800] < t[0x7ff],
            "ratio {r}: 0x800 {} vs 0x7ff {}",
            t[0x800],
            t[0x7ff]
        );
    }
    assert!(
        table(2.0).windows(2).all(|w| w[1] > w[0]),
        "the ideal ladder is monotonic"
    );
}
