use sidv_core::supply_device::{Amplifier6581, Parameters, SolveError};

#[test]
fn real_stock_samples_match_independent_four_transistor_kcl_roots() {
    let amp = Amplifier6581::new(Parameters::published_6581()).unwrap();
    let rows =
        include_str!("../../../tests/fixtures/supply/python-bracket-values.csv");
    let mut max_error = 0.0f64;
    let mut max_residual = 0.0f64;
    let mut count = 0;
    for row in rows.lines() {
        let values: Vec<f64> = row.split(',').map(|v| v.parse().unwrap()).collect();
        let roots = amp.roots(values[0]).unwrap();
        assert!(!roots.is_empty(), "no KCL root for input {}", values[0]);
        let point = roots.points[..roots.len]
            .iter()
            .min_by(|a, b| {
                (a.output_volts - values[1])
                    .abs()
                    .total_cmp(&(b.output_volts - values[1]).abs())
            })
            .unwrap();
        max_error = max_error.max((point.output_volts - values[2]).abs());
        max_residual = max_residual.max(point.max_residual_amps);
        assert!((point.supply_amps - point.device_amps[0] - point.device_amps[2]).abs() < 1e-15);
        assert!(point.device_amps.iter().all(|i| i.is_finite() && *i >= 0.0));
        count += 1;
    }
    println!(
        "{count} stock inputs: maximum independent voltage difference {max_error:e} V, KCL residual {max_residual:e} A"
    );
    assert_eq!(count, 31);
    assert!(max_error < 50e-6 && max_residual < 10e-9);
}

#[test]
fn invalid_device_requests_are_rejected() {
    let mut p = Parameters::published_6581();
    p.geometry[1] = 0.0;
    assert!(matches!(
        Amplifier6581::new(p),
        Err(SolveError::InvalidInput)
    ));
    p = Parameters::published_6581();
    p.supply_volts = f64::INFINITY;
    assert!(matches!(
        Amplifier6581::new(p),
        Err(SolveError::InvalidInput)
    ));
    let amp = Amplifier6581::new(Parameters::published_6581()).unwrap();
    assert!(matches!(amp.roots(f64::NAN), Err(SolveError::InvalidInput)));
    assert!(matches!(amp.roots(-1.0), Err(SolveError::InvalidInput)));
}

#[test]
fn independent_circuit_reference_matches_at_two_extrapolated_supplies() {
    let rows = include_str!(
        "../../../tests/fixtures/supply/python-multisupply-values.csv"
    );
    let mut cases = 0;
    let mut worst = 0.0f64;
    let mut max_kcl = 0.0f64;
    for row in rows.lines() {
        let data: Vec<f64> = row.split(',').map(|s| s.parse().unwrap()).collect();
        let mut params = Parameters::published_6581();
        params.supply_volts = data[0];
        let roots = Amplifier6581::new(params).unwrap().roots(data[1]).unwrap();
        assert_eq!(
            roots.len, 1,
            "independent scan found one root for each selected case"
        );
        let point = roots.points[..roots.len]
            .iter()
            .min_by(|a, b| {
                (a.output_volts - data[2])
                    .abs()
                    .total_cmp(&(b.output_volts - data[2]).abs())
            })
            .unwrap();
        worst = worst.max((point.output_volts - data[2]).abs());
        max_kcl = max_kcl.max(point.max_residual_amps);
        cases += 1;
    }
    println!("{cases} extrapolated cases: independent root error {worst:e} V, KCL {max_kcl:e} A");
    assert_eq!(cases, 6);
    assert!(worst < 50e-6 && max_kcl < 10e-9);
}
