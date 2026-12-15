//! Solve the actual current cell against independent BJT current-ratio equations.
use sidv_core::feedback::*;

// Independent bracketed node solve uses collector-current exponentials, not
// production tanh, its analytic Jacobian, or its root-iteration implementation.
fn reference(source: f64, amount: f64) -> (f64, f64) {
    let bias = MAX_BIAS_AMPS * amount;
    let mut lo = -1.1;
    let mut hi = 1.1;
    for _ in 0..120 {
        let v = (lo + hi) * 0.5;
        let ratio = (v / THERMAL_VOLTS).exp();
        let current = bias * (ratio - 1.0) / (ratio + 1.0);
        let kcl = (source - v) / INPUT_SERIES_OHMS
            - v / INPUT_SHUNT_OHMS
            - current / (2.0 * CURRENT_GAIN);
        if kcl > 0.0 {
            lo = v;
        } else {
            hi = v;
        }
    }
    let v = (lo + hi) * 0.5;
    let ratio = (v / THERMAL_VOLTS).exp();
    (v, bias * (ratio - 1.0) / (ratio + 1.0))
}

#[test]
fn current_cell_matches_independent_transistor_current_ratios_and_kcl() {
    let mut worst_node = 0.0f64;
    let mut worst_current = 0.0f64;
    let mut iterations = 0;
    for amount in [0.0, 0.001, 0.1, 0.5, 1.0] {
        for step in -400..=400 {
            let source = f64::from(step) * 0.05;
            let actual = current_cell(source, amount).unwrap();
            let (node, current) = reference(source, amount);
            worst_node = worst_node.max((actual.differential_volts - node).abs());
            worst_current = worst_current.max((actual.output_amps - current).abs());
            iterations = iterations.max(actual.iterations);
            assert!(actual.residual_amps.abs() <= 1e-18);
            assert!(actual.output_amps.abs() <= MAX_BIAS_AMPS * amount);
            let opposite = current_cell(-source, amount).unwrap();
            assert!((actual.output_amps + opposite.output_amps).abs() < 1e-18);
        }
    }
    println!(
        "4005 actual electrical points: node {worst_node:e} V, current {worst_current:e} A, max iterations {iterations}"
    );
    assert!(worst_node < 1e-12 && worst_current < 1e-15);
}

#[test]
fn finite_input_loading_and_small_signal_transconductance_follow_the_circuit() {
    for amount in [0.001, 0.1, 0.5, 1.0] {
        let gm = MAX_BIAS_AMPS * amount / (2.0 * THERMAL_VOLTS);
        let input_resistance = 2.0 * CURRENT_GAIN / gm;
        let parallel = 1.0 / (1.0 / INPUT_SHUNT_OHMS + 1.0 / input_resistance);
        let expected = gm * parallel / (INPUT_SERIES_OHMS + parallel);
        let measured = current_cell(1e-6, amount).unwrap().output_amps / 1e-6;
        assert!((measured / expected - 1.0).abs() < 1e-9);
        let cell = current_cell(1.0, amount).unwrap();
        assert!(
            cell.differential_volts < 0.05,
            "finite transistor input loading"
        );
        assert!((cell.source_amps - cell.shunt_amps - cell.input_amps).abs() < 1e-18);
    }
    for (source, amount) in [
        (f64::NAN, 0.5),
        (0.0, f64::INFINITY),
        (f64::INFINITY, 0.5),
        (0.0, -0.1),
        (0.0, 1.1),
    ] {
        assert_eq!(current_cell(source, amount), Err(CurrentCellError::Input));
    }
}

#[test]
fn actual_capacitor_charge_and_dc_block_follow_loaded_physical_time() {
    for amount in [0.0, 0.1, 1.0] {
        let gm = MAX_BIAS_AMPS * amount / (2.0 * THERMAL_VOLTS);
        let parallel = 1.0 / (1.0 / INPUT_SHUNT_OHMS + gm / (2.0 * CURRENT_GAIN));
        let tau = (INPUT_SERIES_OHMS + parallel) * COUPLING_FARADS;
        for hz in [985_248.0 / 128.0, 1_000_000.0, 1_022_727.0 * 8.0] {
            let steps = (0.010_f64 * hz).ceil() as u32;
            let elapsed = f64::from(steps) / hz;
            let source = 1e-5;
            let mut network = CouplingState::default();
            for _ in 0..steps {
                network
                    .advance_constant_source(1.0 / hz, source, amount)
                    .unwrap();
            }
            let expected_voltage = source * (1.0 - (-elapsed / tau).exp());
            assert!((network.capacitor_volts - expected_voltage).abs() < 1e-13);
            assert_eq!(
                network.charge_coulombs(),
                network.capacitor_volts * COUPLING_FARADS
            );
            let before = network;
            // Evaluating another control does not rewrite a physical charge.
            CouplingState::derivative_at(network.capacitor_volts, source, 1.0 - amount).unwrap();
            assert_eq!(network, before);
            assert_eq!(
                network.advance_constant_source(f64::NAN, source, amount),
                Err(CurrentCellError::Interval)
            );
            assert_eq!(network, before);
        }
    }
}
