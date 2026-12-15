//! Phase 2a: the physical filters' component values move the sound the way the
//! circuit equations say they should.

use sidv_core::circuit::{Circuit6581, Circuit8580};
use sidv_core::{ChipConfig, ChipModel, Sid};

const RATE: u32 = 48_000;

/// Voice 1 square wave (pulse 50%) at ~110 Hz into the low-pass filter with
/// resonance `res` and cutoff register `cutoff`; 0.5 s after 0.2 s of settling.
fn render(cfg: &ChipConfig, cutoff: u16, res: u8) -> Vec<f64> {
    let mut cfg = *cfg;
    cfg.sample_freq = RATE;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [
        (0x00, 0xd3), // ~110 Hz at PAL
        (0x01, 0x07),
        (0x02, 0x00),
        (0x03, 0x08),
        (0x05, 0x00),
        (0x06, 0xf0),
        (0x15, (cutoff & 7) as u8),
        (0x16, (cutoff >> 3) as u8),
        (0x17, (res << 4) | 1),
        (0x18, 0x1f),
        (0x04, 0x41),
    ] {
        sid.write(r, v);
    }
    let mut out = Vec::new();
    let mut buf = [0i16; 4096];
    while out.len() < (RATE as usize * 7) / 10 {
        let mut delta = 20_000;
        while delta > 0 {
            let (n, rest) = sid.sample(delta, &mut buf, 1);
            out.extend(buf[..n].iter().map(|&s| f64::from(s)));
            delta = rest;
        }
    }
    out.split_off(RATE as usize / 5)
}

/// High-frequency content: RMS of the first difference over the RMS (rises with
/// the cutoff).
fn brightness(x: &[f64]) -> f64 {
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    let rms = (x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
    let d =
        (x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f64>() / (x.len() - 1) as f64).sqrt();
    d / rms.max(1e-9)
}

/// Peak-to-peak over RMS: rises with resonant ringing on the square's edges.
fn crest(x: &[f64]) -> f64 {
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    let rms = (x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / x.len() as f64).sqrt();
    let (lo, hi) = x
        .iter()
        .fold((f64::MAX, f64::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    (hi - lo) / rms.max(1e-9)
}

fn with_6581(c: Circuit6581) -> ChipConfig {
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.circuit.mos6581 = c;
    cfg
}

fn with_8580(c: Circuit8580) -> ChipConfig {
    let mut cfg = ChipConfig::new(ChipModel::Mos8580);
    cfg.circuit.mos8580 = c;
    cfg
}

#[test]
fn smaller_caps_brighten_the_6581() {
    let stock = brightness(&render(&with_6581(Circuit6581::STOCK), 0x200, 0));
    let galway = brightness(&render(
        &with_6581(Circuit6581 {
            cap: 330e-12,
            cap2: 330e-12,
            ..Circuit6581::STOCK
        }),
        0x200,
        0,
    ));
    let old = brightness(&render(
        &with_6581(Circuit6581 {
            cap: 2200e-12,
            cap2: 2200e-12,
            ..Circuit6581::STOCK
        }),
        0x200,
        0,
    ));
    assert!(
        galway > stock * 1.05 && stock > old * 1.05,
        "330 pF {galway:.3} > 470 pF {stock:.3} > 2200 pF {old:.3}"
    );
}

#[test]
fn smaller_caps_brighten_the_8580() {
    let stock = brightness(&render(&with_8580(Circuit8580::STOCK), 0x100, 0));
    let half = brightness(&render(
        &with_8580(Circuit8580 {
            cap: 11e-9,
            cap2: 11e-9,
            ..Circuit8580::STOCK
        }),
        0x100,
        0,
    ));
    assert!(half > stock * 1.05, "11 nF {half:.3} vs 22 nF {stock:.3}");
}

#[test]
fn more_resonance_gain_rings_more_on_the_6581() {
    let mut hot = Circuit6581::STOCK;
    // Halve every resonance amplifier gain (1/Q): a "resonance mod".
    hot.resonance.iter_mut().for_each(|g| *g *= 0.5);
    let stock = crest(&render(&with_6581(Circuit6581::STOCK), 0x200, 8));
    let modded = crest(&render(&with_6581(hot), 0x200, 8));
    assert!(
        modded > stock * 1.05,
        "modded {modded:.3} vs stock {stock:.3}"
    );
}

#[test]
fn more_resonance_gain_rings_more_on_the_8580() {
    // Larger input resistors lower the resonance amplifier gain (1/Q).
    let hot = Circuit8580 {
        res_input: [1.0, 1.4, 2.0, 5.6],
        ..Circuit8580::STOCK
    };
    let stock = crest(&render(&with_8580(Circuit8580::STOCK), 0x100, 15));
    let modded = crest(&render(&with_8580(hot), 0x100, 15));
    assert!(
        modded > stock * 1.05,
        "modded {modded:.3} vs stock {stock:.3}"
    );
}

#[test]
fn supply_changes_stay_bounded_and_audible() {
    for (cfg, name) in [
        (
            with_6581(Circuit6581 {
                vdd: 10.5,
                ..Circuit6581::STOCK
            }),
            "6581 10.5 V",
        ),
        (
            with_6581(Circuit6581 {
                vdd: 13.5,
                ..Circuit6581::STOCK
            }),
            "6581 13.5 V",
        ),
        (
            with_8580(Circuit8580 {
                vdd: 8.0,
                ..Circuit8580::STOCK
            }),
            "8580 8 V",
        ),
        (
            with_8580(Circuit8580 {
                vdd: 10.0,
                ..Circuit8580::STOCK
            }),
            "8580 10 V",
        ),
    ] {
        let x = render(&cfg, 0x300, 10);
        let rms = (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt();
        assert!(rms > 100.0, "{name}: silent ({rms:.1})");
        assert!(x.iter().all(|v| v.abs() < 32767.0), "{name}: clipped");
    }
}

#[test]
fn live_circuit_change_takes_effect() {
    let cfg = with_6581(Circuit6581::STOCK);
    let mut sid = Sid::from_chip_config(&ChipConfig {
        sample_freq: RATE,
        ..cfg
    });
    let before = sid.chip_config().circuit;
    let modded = ChipConfig {
        sample_freq: RATE,
        ..with_6581(Circuit6581 {
            cap: 1000e-12,
            ..Circuit6581::STOCK
        })
    };
    sid.apply_config(&modded);
    assert_ne!(sid.chip_config().circuit, before);
    assert_eq!(sid.chip_config().circuit.mos6581.cap, 1000e-12);
}

/// Voice 1 with control `ctrl` (gate added) at ~440 Hz, PW 50%, no filter; AC
/// RMS over 0.5 s after 0.5 s of settling.
fn wave_level(model: ChipModel, mixer: sidv_core::circuit::WaveMixer, ctrl: u8) -> (f64, Vec<i16>) {
    let mut cfg = ChipConfig::new(model);
    cfg.sample_freq = RATE;
    cfg.circuit.wave_mixer = mixer;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [(0x00, 0x2b), (0x01, 0x1d), (0x02, 0x00), (0x03, 0x08), (0x05, 0x00), (0x06, 0xf0), (0x18, 0x0f), (0x04, ctrl | 1)] {
        sid.write(r, v);
    }
    let mut out = Vec::new();
    let mut buf = [0i16; 4096];
    while out.len() < RATE as usize {
        let (n, _) = sid.sample(10_000, &mut buf, 1);
        out.extend_from_slice(&buf[..n]);
    }
    let x: Vec<f64> = out[RATE as usize / 2..].iter().map(|&s| f64::from(s)).collect();
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    ((x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / x.len() as f64).sqrt(), out)
}

#[test]
fn stock_6581_pulse_saw_at_half_width_is_silent() {
    use sidv_core::circuit::WaveMixer;
    // Sample-to-sample change: blind to the output stage's slow DC settling.
    let motion = |x: &[i16]| x[RATE as usize / 2..].windows(2).map(|w| (f64::from(w[1]) - f64::from(w[0])).abs()).sum::<f64>();
    let pulse = motion(&wave_level(ChipModel::Mos6581, WaveMixer::Stock, 0x40).1);
    let ps = motion(&wave_level(ChipModel::Mos6581, WaveMixer::Stock, 0x60).1);
    // The combination pulls the accumulator MSB low: the oscillator never reaches
    // the upper half where the 50% pulse is high (libresidfp: -85 dB).
    assert!(ps < pulse * 0.001, "pulse {pulse:.1}, pulse+saw {ps:.1}");
}

#[test]
fn strong_ps_6581_plays_pulse_saw() {
    use sidv_core::circuit::WaveMixer;
    let (pulse, _) = wave_level(ChipModel::Mos6581, WaveMixer::StrongPs, 0x40);
    let (ps, _) = wave_level(ChipModel::Mos6581, WaveMixer::StrongPs, 0x60);
    // libresidfp with strong P+S: -7.6 dB re pulse alone.
    let db = 20.0 * (ps / pulse).log10();
    assert!((-10.0..-5.0).contains(&db), "pulse+saw {db:.1} dB re pulse");
}

#[test]
fn summed_dacs_stack_waveforms() {
    use sidv_core::circuit::WaveMixer;
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let (pulse, _) = wave_level(model, WaveMixer::Summed, 0x40);
        let (ps, _) = wave_level(model, WaveMixer::Summed, 0x60);
        let (pts, _) = wave_level(model, WaveMixer::Summed, 0x70);
        assert!(ps > pulse && pts > ps * 0.9, "{model:?}: pulse {pulse:.0}, +saw {ps:.0}, +tri {pts:.0}");
        // A single waveform is untouched by the mod.
        assert_eq!(wave_level(model, WaveMixer::Summed, 0x20).1, wave_level(model, WaveMixer::Stock, 0x20).1, "{model:?} saw");
    }
}

/// Peak-to-peak of the AUDIO OUT voltage over 200 000 cycles after 100 000 of
/// settling, with `drive(sid, cycle)` called before every cycle.
fn audio_out_pp(sid: &mut Sid, mut drive: impl FnMut(&mut Sid, u32)) -> f32 {
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for c in 0..300_000u32 {
        drive(sid, c);
        sid.clock();
        if c >= 100_000 {
            let v = sid.audio_out_volts().unwrap();
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    hi - lo
}

/// `voices` voices of full-envelope pulse at 440 Hz, started in phase (test bit
/// released on the same cycle), volume 15, no filter.
fn pulses_in_phase(model: ChipModel, voices: u8) -> f32 {
    let mut sid = Sid::from_chip_config(&ChipConfig::new(model));
    sid.write(0x18, 0x0f);
    for v in 0..voices {
        let b = 7 * v;
        for (r, val) in [(b, 0x2b), (b + 1, 0x1d), (b + 2, 0x00), (b + 3, 0x08), (b + 5, 0x00), (b + 6, 0xf0), (b + 4, 0x08)] {
            sid.write(r, val);
        }
    }
    for v in 0..voices {
        sid.write(7 * v + 4, 0x41);
    }
    audio_out_pp(&mut sid, |_, _| {})
}

/// AUDIO OUT p-p per volt p-p of a 1 kHz sine on EXT IN, direct path (FILT EX
/// off), volume 15, no voices.
fn ext_in_gain(model: ChipModel) -> f32 {
    let mut sid = Sid::from_chip_config(&ChipConfig::new(model));
    sid.write(0x18, 0x0f);
    let w = 2.0 * std::f32::consts::PI * 1000.0 / 985_248.0;
    audio_out_pp(&mut sid, |sid, c| sid.set_ext_in_volts(0.5 * (w * c as f32).sin()))
}

/// The 6581 and 6582 (8580) datasheets' electrical characteristics: AUDIO OUT
/// at volume max (one voice; all voices) and the direct EXT IN path's gain.
#[test]
fn audio_levels_match_the_datasheets() {
    // 6581: one voice 0.25..1.2 V p-p (typ 0.8), all voices 0.75..4 (typ 3).
    let (v1, v3) = (pulses_in_phase(ChipModel::Mos6581, 1), pulses_in_phase(ChipModel::Mos6581, 3));
    assert!((0.25..1.2).contains(&v1) && (0.75..4.0).contains(&v3), "6581: {v1:.2} / {v3:.2} V p-p");
    // Both: "the direct audio path (FILTEX = 0) has unity gain" (6581); 0.8..1.2,
    // typ 1.0 (6582). Calibrated by Circuit*::ext_in_gain.
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let g = ext_in_gain(model);
        assert!((0.95..1.05).contains(&g), "{model:?} EXT IN gain {g:.3}");
    }
}

/// 6582 (8580) datasheet: one voice 0.65..0.95 V p-p (typ 0.8), all voices in
/// phase 1.95..2.85 (typ 2.4). Needs the 0.474 V voice range (libresidfp's 0.24 V,
/// marked FIXME "should theoretically be ~0.474V", gave 0.34 / 1.04).
#[test]
fn audio_levels_8580_voices_match_the_datasheet() {
    let (v1, v3) = (pulses_in_phase(ChipModel::Mos8580, 1), pulses_in_phase(ChipModel::Mos8580, 3));
    assert!((0.65..0.95).contains(&v1) && (1.95..2.85).contains(&v3), "8580: {v1:.2} / {v3:.2} V p-p");
}

/// Noise burst on voice 1 into the filter with EXT IN routed through it too, BP,
/// resonance 15; gate off after 20 ms. Returns the AC RMS of the second half
/// second after the voice stopped (only the feedback loop can sound then).
fn feedback_tail(model: ChipModel, amount: f64) -> f64 {
    let mut cfg = ChipConfig::new(model);
    cfg.sample_freq = RATE;
    cfg.circuit.ext_feedback = amount;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [(0x00, 0xff), (0x01, 0xff), (0x05, 0x00), (0x06, 0xf0), (0x15, 0x00), (0x16, 0x60), (0x17, 0xf9), (0x18, 0x2f), (0x04, 0x81)] {
        sid.write(r, v);
    }
    let mut out = Vec::new();
    let mut buf = [0i16; 4096];
    let mut run = |sid: &mut Sid, cycles: u32, out: &mut Vec<i16>| {
        let mut d = cycles;
        while d > 0 {
            let (n, rest) = sid.sample(d, &mut buf, 1);
            out.extend_from_slice(&buf[..n]);
            d = rest;
        }
    };
    run(&mut sid, 20_000, &mut out);
    sid.write(0x04, 0x80);
    run(&mut sid, 1_000_000, &mut out);
    let tail: Vec<f64> = out[out.len() - RATE as usize / 2..].iter().map(|&s| f64::from(s)).collect();
    let m = tail.iter().sum::<f64>() / tail.len() as f64;
    (tail.iter().map(|v| (v - m).powi(2)).sum::<f64>() / tail.len() as f64).sqrt()
}

/// The feedback mod (AUDIO OUT -> pot -> EXT IN) routed through a band-pass
/// filter rings on by itself near full feedback, and is silent when switched off.
#[test]
fn feedback_mod_self_oscillates_in_band_pass() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let off = feedback_tail(model, 0.0);
        let full = feedback_tail(model, 1.0);
        assert!(off < 50.0, "{model:?}: no feedback should leave silence, got {off:.1}");
        assert!(full > 1000.0, "{model:?}: full feedback should sustain, got {full:.1}");
    }
}

/// AC RMS of voice 1 (saw, 220 Hz, full envelope, volume 15), through the LP filter
/// at cutoff `cutoff` (or not filtered), at supply `vdd`.
fn level_at_vdd(model: ChipModel, vdd: f64, filtered: bool, cutoff: u16) -> f64 {
    let mut cfg = ChipConfig::new(model);
    cfg.sample_freq = RATE;
    match model {
        ChipModel::Mos6581 => cfg.circuit.mos6581.vdd = vdd,
        ChipModel::Mos8580 => cfg.circuit.mos8580.vdd = vdd,
    }
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [(0x00, 0x96), (0x01, 0x0e), (0x05, 0x00), (0x06, 0xf0), (0x15, (cutoff & 7) as u8), (0x16, (cutoff >> 3) as u8), (0x17, u8::from(filtered)), (0x18, 0x1f), (0x04, 0x21)] {
        sid.write(r, v);
    }
    let mut out = Vec::new();
    let mut buf = [0i16; 4096];
    while out.len() < RATE as usize {
        let (n, _) = sid.sample(10_000, &mut buf, 1);
        out.extend_from_slice(&buf[..n]);
    }
    let x: Vec<f64> = out[RATE as usize / 2..].iter().map(|&s| f64::from(s)).collect();
    let m = x.iter().sum::<f64>() / x.len() as f64;
    (x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

#[test]
#[ignore = "survey; run with --nocapture"]
fn supply_survey() {
    for (model, vdds) in [(ChipModel::Mos6581, vec![9.0, 10.5, 11.4, 12.18, 12.6, 13.5, 15.0]), (ChipModel::Mos8580, vec![7.5, 8.55, 9.09, 9.45, 10.0, 12.18])] {
        for vdd in vdds {
            let direct = level_at_vdd(model, vdd, false, 0x400);
            let row: Vec<String> = [0x400u16, 0x200, 0x100, 0x080]
                .iter()
                .map(|&c| format!("LP ${c:03x} {:>6.1} dB", 20.0 * (level_at_vdd(model, vdd, true, c) / direct).log10()))
                .collect();
            println!("{model:?} {vdd:>5.2} V: unfiltered {direct:>6.0} | {}", row.join(" | "));
        }
    }
}

/// A 6581 in a 9 V (C64C/8580) board: "when the filters are switched on you can
/// still hear sound, but it's very soft" (comp.sys.cbm). The unfiltered voice
/// follows the supply (the voice swing is ratiometric); the filtered one loses
/// several dB more.
#[test]
fn a_6581_at_9_volts_has_a_soft_filter() {
    let ratio = |vdd: f64| level_at_vdd(ChipModel::Mos6581, vdd, true, 0x400) / level_at_vdd(ChipModel::Mos6581, vdd, false, 0x400);
    let stock_direct = level_at_vdd(ChipModel::Mos6581, Circuit6581::STOCK.vdd, false, 0x400);
    let low_direct = level_at_vdd(ChipModel::Mos6581, 9.0, false, 0x400);
    let want = 20.0 * (9.0 / Circuit6581::STOCK.vdd).log10();
    let got = 20.0 * (low_direct / stock_direct).log10();
    assert!((got - want).abs() < 1.0, "unfiltered voice at 9 V: {got:.1} dB, supply ratio {want:.1} dB");
    let drop = 20.0 * (ratio(9.0) / ratio(Circuit6581::STOCK.vdd)).log10();
    assert!(drop < -4.0, "filtered sound at 9 V only {drop:.1} dB softer");
}

/// Within the datasheet's 12 V +-5% the filter sounds about the same.
#[test]
fn the_6581_in_spec_supply_range_sounds_alike() {
    let ratio = |vdd: f64| level_at_vdd(ChipModel::Mos6581, vdd, true, 0x400) / level_at_vdd(ChipModel::Mos6581, vdd, false, 0x400);
    let stock = ratio(Circuit6581::STOCK.vdd);
    for vdd in [11.4, 12.6] {
        let d = 20.0 * (ratio(vdd) / stock).log10();
        assert!(d.abs() < 1.0, "{vdd} V: {d:.1} dB vs stock");
    }
}
