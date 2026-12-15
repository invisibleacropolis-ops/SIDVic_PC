use sidv_core::supply_network::SupplyNetwork;

// Independent RK4 integration of the stated electrical KCL and power equations.
// y = voltage, integrated source energy, load energy, resistor heat.
fn reference(y: &mut [f64; 4], dt: f64, vs: f64, r: f64, c: f64, loads: &[f64; 8]) {
    let current: f64 = loads.iter().sum();
    let derivative = |s: [f64; 4]| {
        let source = (vs - s[0]) / r;
        [
            (source - current) / c,
            vs * source,
            s[0] * current,
            source * source * r,
        ]
    };
    let add = |a: [f64; 4], b: [f64; 4], scale: f64| std::array::from_fn(|i| a[i] + b[i] * scale);
    let k1 = derivative(*y);
    let k2 = derivative(add(*y, k1, dt / 2.0));
    let k3 = derivative(add(*y, k2, dt / 2.0));
    let k4 = derivative(add(*y, k3, dt));
    for i in 0..4 {
        y[i] += dt * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]) / 6.0;
    }
}

#[test]
fn actual_passive_rail_tracks_eight_loads_and_conserves_energy() {
    let (r, c, initial) = (22.0, 470e-6, 12.0);
    let mut rail = SupplyNetwork::new(12.0, r, c, initial).unwrap();
    let mut independent = [initial, 0.0, 0.0, 0.0];
    let mut worst = 0.0f64;
    let mut transfers = [0.0f64; 4];
    for (vs, branches, time) in [
        (
            12.0,
            [0.01, 0.02, 0.003, 0.004, 0.005, 0.006, 0.007, 0.008],
            0.006,
        ),
        (
            11.5,
            [0.01, 0.02, 0.003, 0.004, 0.005, 0.006, 0.007, 0.008],
            0.004,
        ),
        (11.5, [-0.015, 0.001, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 0.003),
        (12.0, [0.0; 8], 0.008),
    ] {
        let before = rail.point(&branches).unwrap();
        assert!(rail.set_source_volts(vs));
        assert_eq!(
            before.charge_coulombs,
            rail.point(&branches).unwrap().charge_coulombs
        );
        for _ in 0..100 {
            let (point, energy) = rail.advance_with_energy(time / 100.0, &branches).unwrap();
            transfers[0] += energy.source_joules;
            transfers[1] += energy.load_joules;
            transfers[2] += energy.resistor_joules;
            transfers[3] += energy.capacitor_joules;
            for _ in 0..20 {
                reference(&mut independent, time / 2000.0, vs, r, c, &branches);
            }
            worst = worst.max((point.volts - independent[0]).abs());
            let energy_change = point.stored_joules - 0.5 * c * initial * initial;
            for i in 0..3 {
                assert!((transfers[i] - independent[i + 1]).abs() < 1e-8);
            }
            assert!((transfers[3] - energy_change).abs() < 1e-8);
            assert!((transfers[0] - transfers[1] - transfers[2] - transfers[3]).abs() < 1e-8);
            assert!(
                (independent[1] - independent[2] - independent[3] - energy_change).abs() < 1e-8
            );
        }
    }
    println!("maximum rail voltage difference {worst:e} V");
    assert!(worst < 1e-6);
}

#[test]
fn source_and_invalid_requests_do_not_inject_capacitor_charge() {
    assert!(SupplyNetwork::new(12.0, 0.0, 1e-3, 12.0).is_none());
    assert!(SupplyNetwork::new(12.0, 1.0, f64::NAN, 12.0).is_none());
    let mut rail = SupplyNetwork::new(12.0, 10.0, 1e-3, 9.0).unwrap();
    let initial = rail.point(&[0.0; 8]).unwrap();
    assert!(rail.set_source_volts(15.0));
    assert_eq!(
        rail.advance(0.0, &[0.0; 8]).unwrap().charge_coulombs,
        initial.charge_coulombs
    );
    assert!(!rail.set_source_volts(f64::INFINITY));
    assert!(rail.advance(-1.0, &[0.0; 8]).is_none());
    let mut invalid = [0.0; 8];
    invalid[4] = f64::NAN;
    assert!(rail.advance(1.0, &invalid).is_none());
    assert!(rail.advance_with_energy(1.0, &invalid).is_none());
    assert!(rail.advance_with_energy(-1.0, &[0.0; 8]).is_none());
    let (unchanged, energy) = rail.advance_with_energy(0.0, &[0.0; 8]).unwrap();
    assert_eq!(unchanged.charge_coulombs, initial.charge_coulombs);
    assert_eq!(
        (
            energy.source_joules,
            energy.load_joules,
            energy.resistor_joules,
            energy.capacitor_joules
        ),
        (0.0, 0.0, 0.0, 0.0)
    );
    assert_eq!(
        rail.point(&[0.0; 8]).unwrap().charge_coulombs,
        initial.charge_coulombs
    );
}

#[test]
fn very_short_interval_resolves_physical_resistor_heat() {
    let (r, c, current, dt) = (10.0, 1e-3, 0.01, 1e-10);
    let mut rail = SupplyNetwork::new(12.0, r, c, 12.0).unwrap();
    let (point, energy) = rail
        .advance_with_energy(dt, &[current, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0])
        .unwrap();
    // Independent short-time leading term for R * integral(I_source^2) dt.
    let expected_heat = r * current * current * dt * dt * dt / (3.0 * (r * c) * (r * c));
    assert!((energy.resistor_joules / expected_heat - 1.0).abs() < 1e-7);
    assert!(energy.resistor_joules > 0.0);
    assert!(point.volts < 12.0);
    assert!(
        (energy.source_joules
            - energy.load_joules
            - energy.resistor_joules
            - energy.capacitor_joules)
            .abs()
            < 1e-17
    );
}
