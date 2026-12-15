//! The declared reduced C64 output model: R7/C37, reduced follower, C13 and load.
//! RF loading is a mid-band passive reduction (R26 + R27 || R28 || R29);
//! full C18/Q5 frequency-dependent loading remains P09 work.

use std::f64::consts::PI;

use sidv_core::external_filter::{BOARD_R_MODULATOR, ExternalFilter};
use sidv_core::{Board, ChipConfig, ChipModel, FilterModel, Sid};

const CLOCK: f64 = 1e6;
/// Pin volts per output unit used for the standalone stage.
const VPU: f64 = 1e-6;

fn stage(model: ChipModel, board: Board) -> ExternalFilter {
    let mut f = ExternalFilter::with_params(model, board, CLOCK);
    f.set_operating_point(ExternalFilter::pin_dc_for(model), VPU);
    f
}

/// Steady-state response to a sine of `amp` volts at `hz`: (gain, output
/// samples over the measured whole periods, in volts).
fn sine(f: &mut ExternalFilter, hz: f64, amp: f64) -> (f64, Vec<f64>) {
    let period = CLOCK / hz;
    // Settle for the slowest time constant (C13 into the load) and whole periods.
    let settle = (period * (CLOCK * 2.0 / period).ceil().max(4.0)) as u64;
    let n = (period * (40_000.0 / period).ceil().max(2.0)).round() as u64;
    let x = |t: u64| amp / VPU * (2.0 * PI * hz * t as f64 / CLOCK).sin();
    for t in 0..settle {
        f.clock(x(t) as i32);
    }
    let (mut re, mut im, mut out) = (0.0, 0.0, Vec::new());
    for t in settle..settle + n {
        f.clock(x(t) as i32);
        let y = f64::from(f.output()) * VPU;
        let w = 2.0 * PI * hz * t as f64 / CLOCK;
        re += y * w.sin();
        im += y * w.cos();
        out.push(y);
    }
    (2.0 * (re * re + im * im).sqrt() / n as f64 / amp, out)
}

/// The schematic's small-signal response: R7/C37 low-pass, then C13 into the
/// load through the follower's output resistance (re + R7 / beta).
fn analytic(model: ChipModel, board: Board, hz: f64) -> f64 {
    let ie = (ExternalFilter::pin_dc_for(model) - 0.65) / (1e3 + board.r_base / 200.0);
    let r_out = 0.026 / ie + board.r_base / 200.0;
    let rl = if board.modulator { 1.0 / (1.0 / board.load_ohms + 1.0 / BOARD_R_MODULATOR) } else { board.load_ohms };
    let w = 2.0 * PI * hz;
    let lp = 1.0 / (1.0 + (w * board.r_base * board.c_lp).powi(2)).sqrt();
    let t = w * (rl + r_out) * board.c_out;
    lp * t / (1.0 + t * t).sqrt() * rl / (rl + r_out)
}

fn db(x: f64) -> f64 {
    20.0 * x.log10()
}

#[test]
fn modulator_midband_reduction_uses_the_schematic_resistors() {
    // Schematic 251025: R28 is 47k, not the previously transcribed 4.7k.
    assert!((BOARD_R_MODULATOR - 6311.37).abs() < 0.01, "{BOARD_R_MODULATOR}");
}

#[test]
fn board_response_matches_the_declared_network() {
    let boards = [
        Board::STOCK,
        Board { load_ohms: 600.0, ..Board::STOCK },
        Board { load_ohms: 100e3, modulator: false, ..Board::STOCK },
        Board { c_lp: 0.0, ..Board::STOCK },
        Board { r_base: 8.2e3, c_out: 22e-6, ..Board::STOCK },
    ];
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for board in boards {
            for hz in [2.0, 5.0, 20.0, 100.0, 1000.0, 10e3, 16e3, 20e3] {
                // 10 mV: far from the follower's cutoff.
                let (g, _) = sine(&mut stage(model, board), hz, 0.01);
                let want = analytic(model, board, hz);
                assert!(
                    (db(g) - db(want)).abs() < 0.1,
                    "{model:?} {board:?} {hz} Hz: {:.2} dB, schematic {:.2} dB",
                    db(g),
                    db(want)
                );
            }
        }
    }
    // The stock board's corners: C13 into 10k || modulator, and R7/C37.
    let hp = |hz| db(analytic(ChipModel::Mos6581, Board::STOCK, hz)) - db(analytic(ChipModel::Mos6581, Board::STOCK, 1000.0));
    assert!((hp(4.055) + 3.0).abs() < 0.1, "HP corner: {:.2} dB at 4.055 Hz", hp(4.055));
    assert!((hp(15_915.0) + 3.0).abs() < 0.1, "LP corner: {:.2} dB at 15.9 kHz", hp(15_915.0));
}

/// Total harmonic distortion of a whole-period sine record at `hz`.
fn thd(y: &[f64], hz: f64) -> f64 {
    let bin = |k: f64| {
        let (mut re, mut im) = (0.0, 0.0);
        for (t, v) in y.iter().enumerate() {
            let w = 2.0 * PI * k * hz * t as f64 / CLOCK;
            re += v * w.sin();
            im += v * w.cos();
        }
        (re * re + im * im).sqrt()
    };
    let h1 = bin(1.0);
    ((2..=9).map(|k| bin(f64::from(k)).powi(2)).sum::<f64>()).sqrt() / h1
}

#[test]
fn follower_cuts_off_into_low_loads() {
    // The follower sinks no more than its idle emitter current: negative swings
    // stop at Ie * (R38 || (load + r_out)). Datasheet maximum swing: 6581 4 V p-p,
    // 8580 2.85 V p-p.
    for (model, peak) in [(ChipModel::Mos6581, 2.0), (ChipModel::Mos8580, 1.425)] {
        let ie = (ExternalFilter::pin_dc_for(model) - 0.65) / (1e3 + 10e3 / 200.0);
        let clean = |load: f64| {
            let rl = 1.0 / (1.0 / load + 1.0 / BOARD_R_MODULATOR) + 0.026 / ie + 50.0;
            ie * 1.0 / (1.0 / 1e3 + 1.0 / rl)
        };
        // A line input: clean at full swing.
        let (_, y) = sine(&mut stage(model, Board::STOCK), 1000.0, peak);
        let d = thd(&y, 1000.0);
        assert!(d < 0.001, "{model:?} into 10k: THD {:.3}%", d * 100.0);
        // Below / above the computed onset into 32 ohm headphones.
        let board = Board { load_ohms: 32.0, ..Board::STOCK };
        let onset = clean(32.0);
        let (_, y) = sine(&mut stage(model, board), 1000.0, onset * 0.9);
        let below = thd(&y, 1000.0);
        let (_, y) = sine(&mut stage(model, board), 1000.0, onset * 1.5);
        let above = thd(&y, 1000.0);
        assert!(below < 0.005, "{model:?} 32 ohm at 0.9x onset ({onset:.2} V): THD {:.2}%", below * 100.0);
        assert!(above > 0.03, "{model:?} 32 ohm at 1.5x onset: THD {:.2}%", above * 100.0);
        // Full swing into headphones: clipped on the negative side only.
        let (_, y) = sine(&mut stage(model, board), 1000.0, peak);
        let (lo, hi) = y.iter().fold((0.0f64, 0.0f64), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(hi > -lo * 1.3, "{model:?} 32 ohm full swing: peaks {lo:.3} / {hi:.3} V");
    }
}

#[test]
fn changing_board_components_keeps_capacitor_voltages_and_solves_the_new_load() {
    let mut f = ExternalFilter::with_params(ChipModel::Mos6581, Board::STOCK, CLOCK);
    f.set_operating_point(6.0, VPU);
    f.shift_dc(30_000);
    for t in 0..20_000u32 {
        f.clock(30_000 + ((f64::from(t) * 0.006).sin() * 5000.0) as i32);
    }
    for board in [
        Board { load_ohms: 47e3, c_out: 22e-6, r_base: 8.2e3, ..Board::STOCK },
        Board { load_ohms: 32.0, modulator: false, c_lp: 0.0, ..Board::STOCK },
        Board::STOCK,
    ] {
        let (base, cap, _) = f.voltages();
        f.set_params(board);
        let (new_base, new_cap, jack) = f.voltages();
        assert!((new_base - base).abs() < 1e-9, "base capacitor changed: {base} -> {new_base}");
        assert!((new_cap - cap).abs() < 1e-9, "coupling capacitor changed: {cap} -> {new_cap}");

        // Independent DC node calculation for the same held capacitor voltages.
        let ie = (6.0 - 0.65) / (1e3 + board.r_base / 200.0);
        let base_idle = 6.0 - ie * board.r_base / 200.0;
        let emitter_idle = ie * 1e3;
        let ve = base - base_idle;
        let vc = cap - emitter_idle;
        let load = if board.modulator {
            1.0 / (1.0 / board.load_ohms + 1.0 / BOARD_R_MODULATOR)
        } else {
            board.load_ohms
        };
        let rout = 0.026 / ie + board.r_base / 200.0;
        let current = (ve - vc) / (rout + load);
        let expected = if ie + ve / 1e3 + current < 0.0 {
            let emitter = (vc / load - ie) / (1.0 / 1e3 + 1.0 / load);
            emitter - vc
        } else {
            current * load
        };
        assert!((jack - expected).abs() < 1e-9, "load KCL: {jack} vs {expected}");
    }
}

#[test]
fn actual_sid_board_reconfiguration_keeps_physical_capacitor_voltages() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.filter_model = FilterModel::Ekv;
        let mut sid = Sid::from_chip_config(&cfg);
        for (reg, value) in [(0, 0x34), (1, 0x12), (5, 0), (6, 0xf0), (4, 0x21), (24, 0x0f)] {
            sid.write(reg, value);
        }
        sid.clock_delta(4000);
        let before = sid.probe().ext;
        cfg.ext_filter = Board {
            r_base: 8.2e3,
            c_out: 22e-6,
            load_ohms: 47e3,
            ..Board::STOCK
        };
        sid.try_apply_config(&cfg).unwrap();
        let after = sid.probe().ext;
        assert!((after.base_volts - before.base_volts).abs() < 1e-9, "{model:?} base");
        assert!(
            (after.coupling_volts - before.coupling_volts).abs() < 1e-9,
            "{model:?} coupling"
        );
        assert!(after.output_volts.is_finite(), "{model:?} jack");
        sid.clock();
        assert!(sid.probe().ext.output_volts.is_finite(), "{model:?} next cycle");
    }
}

/// One second of a 6581 voice 1 sawtooth at full volume.
fn chip(board: Board) -> Vec<f64> {
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.filter_model = FilterModel::Ekv;
    cfg.ext_filter = board;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [(0x00, 0x00), (0x01, 0x10), (0x05, 0x00), (0x06, 0xf0), (0x18, 0x0f), (0x04, 0x21)] {
        sid.write(r, v);
    }
    let mut buf = vec![0i16; 48_000];
    let mut done = 0;
    while done < buf.len() {
        let (n, _) = sid.sample(1_000_000, &mut buf[done..], 1);
        done += n;
    }
    buf[24_000..].iter().map(|&s| f64::from(s)).collect()
}

#[test]
fn a_chip_through_the_board() {
    let rms = |x: &[f64]| {
        let m = x.iter().sum::<f64>() / x.len() as f64;
        (x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    };
    let line = chip(Board::STOCK);
    let phones = chip(Board { load_ohms: 32.0, ..Board::STOCK });
    assert!(rms(&line) > 100.0, "real stock-board chip render");
    // Into 32 ohms the follower's output resistance costs ~9 dB and it clips.
    let d = db(rms(&phones) / rms(&line));
    eprintln!("32 ohm vs line {d:.2} dB");
    assert!(d < -6.0, "32 ohm vs line level: {d:.2} dB");
}

#[test]
fn response_summary_matches_the_executed_stage() {
    for board in [Board::STOCK, Board { load_ohms: 32.0, ..Board::STOCK }] {
        let r = board.response(6.0);
        let (g, _) = sine(&mut stage(ChipModel::Mos6581, board), r.hp_hz, 0.01);
        // Mid-band: the geometric centre of the two corners.
        let (g1k, _) = sine(&mut stage(ChipModel::Mos6581, board), (r.hp_hz * r.lp_hz).sqrt(), 0.01);
        assert!((db(g / g1k) + 3.0).abs() < 0.15, "{board:?}: {:.2} dB at the HP corner", db(g / g1k));
        assert!((db(g1k) - db(r.gain)).abs() < 0.15, "{board:?}: gain {:.2} vs {:.2} dB", db(g1k), db(r.gain));
    }
    assert!((Board::STOCK.response(6.0).hp_hz - 4.055).abs() < 0.05);
    assert!(Board::STOCK.response(6.0).clip_volts > 2.0, "a line input never clips a 6581");
}
