//! The chip knobs, changed live (modulation): each must sound like the chip
//! configured with the same value, without rebuilding tables on the audio thread.

use sidv_core::circuit::WaveMixer;
use sidv_core::{FilterModel, ChipConfig, ChipModel, DacBank, DacParams, Sid, VddSteps};

const RATE: u32 = 48_000;

/// The chip on its physical filter model (EKV 6581 / physical 8580).
fn physical(model: ChipModel) -> ChipConfig {
    let mut c = ChipConfig::new(model);
    c.filter_model = FilterModel::Ekv;
    c
}

/// Voice 1 sawtooth at ~110 Hz into the low-pass at `cutoff`; 0.3 s after 0.1 s.
fn render(cfg: &ChipConfig, cutoff: u16, live: impl FnOnce(&mut Sid)) -> Vec<f64> {
    let mut cfg = *cfg;
    cfg.sample_freq = RATE;
    let mut sid = Sid::from_chip_config(&cfg);
    live(&mut sid);
    for (r, v) in [
        (0x00, 0xd3),
        (0x01, 0x07),
        (0x05, 0x00),
        (0x06, 0xf0),
        (0x15, (cutoff & 7) as u8),
        (0x16, (cutoff >> 3) as u8),
        (0x17, 0x41),
        (0x18, 0x1f),
        (0x04, 0x21),
    ] {
        sid.write(r, v);
    }
    let mut out = Vec::new();
    let mut buf = [0i16; 4096];
    while out.len() < (RATE as usize * 4) / 10 {
        let (n, _) = sid.sample(20_000, &mut buf, 1);
        out.extend(buf[..n].iter().map(|&s| f64::from(s)));
    }
    out.split_off(RATE as usize / 10)
}

/// RMS of the tone: slow drift (a 10 ms moving mean) removed, so a live switch's DC
/// transient through the board's coupling capacitor does not count.
fn rms(x: &[f64]) -> f64 {
    let w = 480;
    let mut acc: f64 = x[..w].iter().sum();
    let mut sum = 0.0;
    for i in w..x.len() {
        let d = x[i] - acc / w as f64;
        sum += d * d;
        acc += x[i] - x[i - w];
    }
    (sum / (x.len() - w) as f64).sqrt()
}

/// Brightness: RMS of the first difference (weights the high harmonics).
fn bright(x: &[f64]) -> f64 {
    (x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

fn db(a: f64, b: f64) -> f64 {
    20.0 * (a / b).log10()
}

#[test]
fn filter_range_is_a_time_scale() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let stock = physical(model);
        let mut halved = stock;
        halved.circuit.mos6581.cap /= 2.0;
        halved.circuit.mos6581.cap2 /= 2.0;
        halved.circuit.mos8580.cap /= 2.0;
        halved.circuit.mos8580.cap2 /= 2.0;
        for cutoff in [0x100u16, 0x300, 0x500] {
            let live = rms(&render(&stock, cutoff, |s| s.set_live_filter_range(1.0)));
            let configured = rms(&render(&halved, cutoff, |_| {}));
            let d = db(live, configured);
            assert!(d.abs() < 0.5, "{model:?} cutoff {cutoff:#x}: {d:.2} dB");
        }
        // And it moves the sound: an octave up is brighter than stock.
        let up = bright(&render(&stock, 0x200, |s| s.set_live_filter_range(1.0)));
        let base = bright(&render(&stock, 0x200, |_| {}));
        assert!(up > base * 1.05, "{model:?}: {up} vs {base}");
    }
}

/// Each knob alone (together, Res boost and Feedback make a nonlinear loop whose
/// settled oscillation depends on the starting state).
#[test]
fn live_plain_values() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let stock = physical(model);
        for k in 0..3 {
            let mut cfg = stock;
            match k {
                0 => cfg.circuit.res_drive = 0.3,
                1 => cfg.circuit.ext_feedback = 0.5,
                _ => cfg.circuit.wave_mixer = WaveMixer::Summed,
            }
            let live = render(&stock, 0x300, |s| match k {
                0 => s.set_live_res_drive(0.3),
                1 => s.set_live_ext_feedback(0.5),
                _ => s.set_live_wave_mixer(WaveMixer::Summed),
            });
            let configured = render(&cfg, 0x300, |_| {});
            for (name, m) in [("level", rms as fn(&[f64]) -> f64), ("brightness", bright)] {
                let d = db(m(&live), m(&configured));
                assert!(d.abs() < 0.5, "{model:?} knob {k} {name}: {d:.2} dB");
            }
        }
        // Feedback does something.
        let fb = render(&stock, 0x300, |s| s.set_live_ext_feedback(0.5));
        assert!(db(rms(&fb), rms(&render(&stock, 0x300, |_| {}))).abs() > 0.5, "{model:?}: no effect");
    }
}

#[test]
fn dac_bank_matches_configured() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let stock = physical(model);
        let mut cfg = stock;
        cfg.dac = DacParams { r2r_ratio: 1.4, ..DacParams::for_model(model) };
        let bank = DacBank::build(model);
        let live = render(&stock, 0x300, |s| {
            s.set_dac_bank(bank.clone());
            s.set_live_dac_ratio(Some(1.4));
        });
        let configured = render(&cfg, 0x300, |_| {});
        let worst = live.iter().zip(&configured).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max);
        assert!(worst <= 1.0, "{model:?}: differs by {worst}");
        // None goes back to the chip's own DAC.
        let back = render(&stock, 0x300, |s| {
            s.set_dac_bank(bank.clone());
            s.set_live_dac_ratio(Some(1.4));
            s.set_live_dac_ratio(None);
        });
        assert_eq!(back, render(&stock, 0x300, |_| {}));
    }
}

#[test]
fn vdd_steps_match_configured() {
    for (model, target) in [(ChipModel::Mos6581, 10.0), (ChipModel::Mos8580, 7.5)] {
        let mut stock = physical(model);
        stock.sample_freq = RATE;
        let steps = VddSteps::prepare(&stock, target - 2.0, target + 2.0);
        let live = rms(&render(&stock, 0x300, |s| {
            s.set_vdd_steps(steps.clone());
            s.set_live_vdd(target);
        }));
        let mut cfg = stock;
        cfg.circuit.mos6581.vdd = target;
        cfg.circuit.mos8580.vdd = target;
        let configured = rms(&render(&cfg, 0x300, |_| {}));
        let d = db(live, configured);
        assert!(d.abs() < 0.5, "{model:?} at {target} V: {d:.2} dB");
    }
}

