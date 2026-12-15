//! Real board-stage timing against independent circuit responses.

use sidv_core::external_filter::ExternalFilter;
use sidv_core::{Board, ChipModel};

const VPU: f64 = 1e-6;
const RATIOS: [f64; 11] = [
    1.0 / 128.0,
    1.0 / 64.0,
    1.0 / 32.0,
    1.0 / 16.0,
    1.0 / 8.0,
    0.25,
    0.5,
    1.0,
    2.0,
    4.0,
    8.0,
];

// Independent small-signal circuit calculation, not Board::response or the
// production step coefficients. RF loading uses the explicitly declared
// mid-band passive reduction; this is not a full RF/hardware oracle.
fn network(model: ChipModel, board: Board) -> (f64, f64, f64) {
    let pin = match model {
        ChipModel::Mos6581 => 6.0,
        ChipModel::Mos8580 => 4.75,
    };
    let ie = (pin - 0.65) / (1000.0 + board.r_base / 200.0);
    let rout = 0.026 / ie + board.r_base / 200.0;
    let rf = 2200.0 + 1.0 / (1.0 / 10000.0 + 1.0 / 47000.0 + 1.0 / 8200.0);
    let load = if board.modulator {
        1.0 / (1.0 / board.load_ohms + 1.0 / rf)
    } else {
        board.load_ohms
    };
    (
        load / (load + rout),
        (load + rout) * board.c_out,
        board.r_base * board.c_lp,
    )
}

fn stage(model: ChipModel, board: Board, clock: f64) -> ExternalFilter {
    let mut f = ExternalFilter::with_params(model, board, clock);
    f.set_operating_point(ExternalFilter::pin_dc_for(model), VPU);
    f
}

#[test]
fn a_dc_step_decays_at_fast_sid_clocks() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for ratio in [4, 8] {
            let clock = 985_248 * ratio;
            let mut stage = ExternalFilter::with_params(model, Board::STOCK, f64::from(clock));
            stage.clock_delta(2 * clock, 1000);
            let residual = stage.output();
            println!("{model:?} {ratio}x: 1000-unit step after 2 s = {residual}");
            assert!(
                residual.abs() <= 1,
                "coupling capacitor must remove DC at {ratio}x: {residual}"
            );
        }
    }
}

#[test]
fn small_coupling_caps_are_stable_at_the_slowest_clock() {
    // A valid edited board: a coupling time constant much shorter than one
    // slow-chip cycle. A real capacitor relaxes; explicit Euler must not grow.
    let clock = 985_248.0 / 128.0;
    let board = Board {
        c_lp: 0.0,
        c_out: 10e-9,
        load_ohms: 32.0,
        modulator: false,
        ..Board::STOCK
    };
    let mut stage = ExternalFilter::with_params(ChipModel::Mos6581, board, clock);
    stage.clock(1000);
    let output = stage.voltages().2 / 9.3e-6;
    assert!(
        output.abs() < 1.0,
        "short physical RC settles within the cycle: {output}"
    );
    for input in [-1000, 1000, 0] {
        stage.clock_delta(100, input);
        let (base, cap, jack) = stage.voltages();
        assert!(base.is_finite() && cap.is_finite() && jack.is_finite());
        assert!(jack.abs() < 0.01);
    }
}

#[test]
fn coupling_decay_matches_physical_time_across_pal_ntsc_and_all_clock_ratios() {
    let mut worst_float_error = 0.0f64;
    let mut worst_pole_error = 0.0f64;
    for bus in [985_248.0, 1_022_727.0] {
        for ratio in RATIOS {
            for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
                let board = Board {
                    c_lp: 0.0,
                    ..Board::STOCK
                };
                let (gain, tau, _) = network(model, board);
                let clock = bus * ratio;
                let mut f = stage(model, board, clock);
                let mut previous = 0;
                for seconds in [tau * 0.1, tau, tau * 3.0, 2.0] {
                    let cycles = (seconds * clock).ceil() as u32;
                    f.clock_delta(cycles - previous, 1000);
                    previous = cycles;
                    let elapsed = f64::from(cycles) / clock;
                    let expected = 1000.0 * gain * (-elapsed / tau).exp();
                    let actual = f.voltages().2 / VPU;
                    let error = (actual - expected).abs();
                    worst_float_error = worst_float_error.max(error);
                    assert!(
                        error < 3e-6,
                        "{model:?} {bus} {ratio}x at {elapsed}s: {actual} vs {expected}"
                    );
                    assert!(
                        (f64::from(f.output()) - expected).abs() <= 1.00001,
                        "integer output quantization"
                    );
                    if seconds == tau {
                        let measured_tau = -elapsed / (actual / (1000.0 * gain)).ln();
                        let pole_error = (measured_tau / tau - 1.0).abs();
                        worst_pole_error = worst_pole_error.max(pole_error);
                        assert!(pole_error < 0.01);
                    }
                }
                assert_eq!(f.output(), 0);
            }
        }
    }
    println!(
        "44 clock/model cases: worst decay error {worst_float_error:.9} input units; worst relative RC pole error {worst_pole_error:.9}"
    );
}

#[test]
fn coupled_base_and_output_caps_match_the_analytic_step_including_equal_poles() {
    let mut worst = 0.0f64;
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let stock = Board::STOCK;
        let (_, stock_tau, tau_lp) = network(model, stock);
        let equal_cap = stock.c_out * tau_lp / stock_tau;
        for c_out in [stock.c_out, equal_cap, equal_cap * (1.0 + 1e-8)] {
            let board = Board { c_out, ..stock };
            let (gain, tau_hp, tau_lp) = network(model, board);
            for clock in [985_248.0 / 128.0, 985_248.0, 985_248.0 * 8.0] {
                let mut f = stage(model, board, clock);
                let mut previous = 0;
                for seconds in [tau_lp * 0.25, tau_lp, tau_lp * 3.0, tau_hp * 3.0] {
                    let cycles = ((seconds * clock).ceil() as u32).max(previous);
                    f.clock_delta(cycles - previous, 1000);
                    previous = cycles;
                    let t = f64::from(cycles) / clock;
                    let expected = if (tau_hp / tau_lp - 1.0).abs() < 1e-6 {
                        1000.0 * gain * t / tau_lp * (-t / tau_lp).exp()
                    } else {
                        1000.0 * gain * tau_hp / (tau_hp - tau_lp)
                            * ((-t / tau_hp).exp() - (-t / tau_lp).exp())
                    };
                    let error = (f.voltages().2 / VPU - expected).abs();
                    worst = worst.max(error);
                    assert!(
                        error < 0.0001,
                        "{model:?} C={c_out}, clock {clock}, t={t}: error {error}"
                    );
                }
            }
        }
    }
    println!("Coupled step including equal poles: worst error {worst:.9} input units");
}

#[test]
fn clock_changes_preserve_voltage_and_elapsed_time_decay() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let board = Board {
            c_lp: 0.0,
            ..Board::STOCK
        };
        let (gain, tau, _) = network(model, board);
        let mut f = stage(model, board, 985_248.0);
        let mut seconds = 0.0;
        for ratio in [1.0, 1.0 / 128.0, 8.0, 0.5, 4.0] {
            let before = f.voltages();
            let clock = 985_248.0 * ratio;
            f.set_clock_frequency(clock);
            assert_eq!(
                f.voltages(),
                before,
                "changing time step must not reset capacitor voltage"
            );
            let cycles = (clock * 0.01).ceil() as u32;
            f.clock_delta(cycles, 1000);
            seconds += f64::from(cycles) / clock;
            let expected = 1000.0 * gain * (-seconds / tau).exp();
            assert!((f.voltages().2 / VPU - expected).abs() < 3e-6);
        }
    }
}

#[test]
fn small_signal_response_matches_the_declared_circuit_on_resolved_sample_grids() {
    let mut worst_db = 0.0f64;
    let mut cases = 0;
    for bus in [985_248.0, 1_022_727.0] {
        for ratio in RATIOS {
            let clock = bus * ratio;
            for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
                let (gain, tau_hp, tau_lp) = network(model, Board::STOCK);
                for hz in [5.0, 100.0, 1000.0, 16_000.0] {
                    // Do not compare an unresolved/aliased sinusoid to an analog
                    // reference. P05 later removes the clock-bound analog grid.
                    if hz > clock / 16.0 {
                        continue;
                    }
                    let mut f = stage(model, Board::STOCK, clock);
                    let period = clock / hz;
                    let settle = (period * (0.4 * clock / period).ceil()) as u64;
                    let n = (period * (0.04 * clock / period).ceil().max(4.0)).round() as u64;
                    let mut re = 0.0;
                    let mut im = 0.0;
                    for t in 0..settle + n {
                        let phase = 2.0 * std::f64::consts::PI * hz * t as f64 / clock;
                        f.clock((10_000.0 * phase.sin()) as i32);
                        if t >= settle {
                            let y = f.voltages().2 / VPU;
                            re += y * phase.sin();
                            im += y * phase.cos();
                        }
                    }
                    let measured = 2.0 * re.hypot(im) / n as f64 / 10_000.0;
                    let w = 2.0 * std::f64::consts::PI * hz;
                    let expected = gain * w * tau_hp
                        / (1.0 + (w * tau_hp).powi(2)).sqrt()
                        / (1.0 + (w * tau_lp).powi(2)).sqrt();
                    let error_db = (20.0 * (measured / expected).log10()).abs();
                    worst_db = worst_db.max(error_db);
                    cases += 1;
                    assert!(
                        error_db < 0.1,
                        "{model:?} {ratio}x {bus} Hz, sine {hz} Hz: {error_db} dB"
                    );
                }
            }
        }
    }
    println!("{cases} resolved sine cases: worst gain error {worst_db:.6} dB");
}
