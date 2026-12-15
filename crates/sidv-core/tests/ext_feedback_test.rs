//! Physical buffer/coupling operation and actual SID ownership, without substitutes.
use sidv_core::{CheckedConfig, ChipConfig, ChipModel, PreparedConfig, Sid, feedback::*};

#[test]
fn real_buffer_branch_obeys_terminal_kcl_and_source_energy() {
    for amount in [0.0, 0.0001, 0.25, 0.5, 1.0] {
        for buffer in [-8.0, 0.0, 5.0, 10.0] {
            for coupling in [-5.0, 0.0, 5.0] {
                for tap in [-10.0, 0.0, 5.0, 12.0] {
                    let state = ExtState {
                        buffer_volts: buffer,
                        coupling_volts: coupling,
                    };
                    let p = ext_point(state, tap, amount).unwrap();
                    if amount == 0.0 {
                        assert_eq!(p.branch_amps, 0.0);
                        assert_eq!(p.source_amps, 0.0);
                        assert_eq!(p.buffer_volts_per_second, 0.0);
                        assert_eq!(p.coupling_volts_per_second, 0.0);
                        continue;
                    }
                    let r = EXT_INPUT_OHMS + (1.0 - amount) * EXT_POT_OHMS;
                    assert!((p.branch_amps * r - (buffer - coupling)).abs() < 1e-13);
                    assert!((p.source_amps * EXT_BUFFER_OHMS - (tap - buffer)).abs() < 1e-13);
                    assert!(
                        (p.buffer_volts_per_second * EXT_BUFFER_FARADS - p.source_amps
                            + p.branch_amps)
                            .abs()
                            < 1e-16
                    );
                    let storage = buffer * EXT_BUFFER_FARADS * p.buffer_volts_per_second
                        + coupling * EXT_COUPLING_FARADS * p.coupling_volts_per_second;
                    let loss = p.source_amps.powi(2) * EXT_BUFFER_OHMS + p.branch_amps.powi(2) * r;
                    assert!((tap * p.source_amps - storage - loss).abs() < 1e-14);
                }
            }
        }
    }
}

#[test]
fn actual_sid_feedback_connects_without_precharge_and_preserves_both_capacitor_charges() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        let mut sid = Sid::from_chip_config(&cfg);
        for (r, v) in [(21, 0), (22, 64), (23, 0xf8), (24, 0x2f)] {
            sid.write(r, v);
        }
        sid.clock_delta(512);
        let before = sid.probe().ext_feedback.unwrap();
        assert_eq!(before.buffer_charge_coulombs, 0.0);
        assert_eq!(before.coupling_charge_coulombs, 0.0);
        sid.set_live_ext_feedback(0.75);
        let on = sid.probe().ext_feedback.unwrap();
        assert_eq!(on.buffer_charge_coulombs, before.buffer_charge_coulombs);
        assert_eq!(on.coupling_charge_coulombs, before.coupling_charge_coulombs);
        sid.clock_delta(64);
        let on = sid.probe().ext_feedback.unwrap();
        assert_ne!(on.buffer_charge_coulombs, 0.0);
        assert_ne!(on.coupling_charge_coulombs, 0.0);
        sid.set_live_ext_feedback(0.0);
        sid.clock_delta(1000);
        let off = sid.probe().ext_feedback.unwrap();
        assert_eq!(off.buffer_charge_coulombs, on.buffer_charge_coulombs);
        assert_eq!(off.coupling_charge_coulombs, on.coupling_charge_coulombs);
        assert_eq!(off.branch_amps, 0.0);
        sid.set_live_ext_feedback(0.5);
        let before = sid.probe().ext_feedback.unwrap();
        let mut changed = cfg;
        match model {
            ChipModel::Mos6581 => changed.circuit.mos6581.cap *= 1.25,
            ChipModel::Mos8580 => changed.circuit.mos8580.cap *= 1.25,
        }
        let mut prepared = PreparedConfig::build(CheckedConfig::new(changed).unwrap(), 51);
        let resources = sidv_core::resource_activity();
        sid.apply_prepared(&mut prepared);
        assert_eq!(sidv_core::resource_activity(), resources);
        let after = sid.probe().ext_feedback.unwrap();
        assert_eq!(after.buffer_charge_coulombs, before.buffer_charge_coulombs);
        assert_eq!(
            after.coupling_charge_coulombs,
            before.coupling_charge_coulombs
        );
        assert_eq!(after.amount, before.amount);
        sid.reset();
        let reset = sid.probe().ext_feedback.unwrap();
        assert_eq!(reset.buffer_charge_coulombs, 0.0);
        assert_eq!(reset.coupling_charge_coulombs, 0.0);
        assert_eq!(reset.amount, 0.5);
    }
}

#[test]
fn active_feedback_preserves_charge_across_clock_changes_and_equal_absolute_clocks() {
    use sidv_core::{SamplingMethod, clock};
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.circuit.ext_feedback = 0.5;
        cfg.circuit.res_drive = 0.2;
        let seed = Sid::from_chip_config(&cfg);
        for (bus, ratio, other_bus) in [
            (clock::PAL, 1.0 / 128.0, 500_000),
            (clock::NTSC, 1.0, 1_000_000),
            (clock::PAL, 8.0, 2_000_000),
        ] {
            let mut a = seed.clone();
            let mut b = seed.clone();
            let charge = a.probe().ext_feedback.unwrap();
            a.set_sampling_parameters(SamplingMethod::Resample, bus, 48_000)
                .unwrap();
            a.set_live_clock(ratio);
            let after = a.probe().ext_feedback.unwrap();
            assert_eq!(charge.buffer_charge_coulombs, after.buffer_charge_coulombs);
            assert_eq!(
                charge.coupling_charge_coulombs,
                after.coupling_charge_coulombs
            );
            b.set_sampling_parameters(SamplingMethod::Resample, other_bus, 48_000)
                .unwrap();
            b.set_live_clock(f64::from(bus) * ratio / f64::from(other_bus));
            for sid in [&mut a, &mut b] {
                for (r, v) in [(21, 0), (22, 64), (23, 0xf8), (24, 0x2f)] {
                    sid.write(r, v);
                }
                sid.set_ext_in_volts(0.05);
            }
            let ticks = (f64::from(bus) * ratio * 0.0002).ceil() as u32;
            for _ in 0..ticks {
                a.clock();
                b.clock();
            }
            let ea = a.probe().ext_feedback.unwrap();
            let eb = b.probe().ext_feedback.unwrap();
            assert!((ea.buffer_volts - eb.buffer_volts).abs() < 1e-10);
            assert!((ea.coupling_volts - eb.coupling_volts).abs() < 1e-10);
            let pa = a.probe().physical_filter.unwrap();
            let pb = b.probe().physical_filter.unwrap();
            for i in 0..2 {
                assert!((pa.capacitor_volts[i] - pb.capacitor_volts[i]).abs() < 1e-10);
                assert!(
                    (pa.last_step_current_amps[i] - pb.last_step_current_amps[i]).abs() < 1e-14
                );
            }
            for i in 0..3 {
                assert!((pa.nodes_volts[i] - pb.nodes_volts[i]).abs() < 1e-10);
            }
        }
    }
}

#[test]
fn buffered_ext_dc_block_matches_the_two_pole_rc_solution_at_multiple_steps() {
    let amount = 0.5;
    let resistance = EXT_INPUT_OHMS + (1.0 - amount) * EXT_POT_OHMS;
    let a = -(1.0 / EXT_BUFFER_OHMS + 1.0 / resistance) / EXT_BUFFER_FARADS;
    let b = 1.0 / (resistance * EXT_BUFFER_FARADS);
    let c = 1.0 / (resistance * EXT_COUPLING_FARADS);
    let d = -c;
    let disc = ((a - d) * (a - d) + 4.0 * b * c).sqrt();
    let fast = (a + d - disc) * 0.5;
    let slow = (a + d + disc) * 0.5;
    let source = 4.0;
    let seconds = 0.025;
    let exact_delta = (source / (EXT_BUFFER_OHMS * EXT_BUFFER_FARADS))
        * ((fast * seconds).exp() - (slow * seconds).exp())
        / (fast - slow);
    let expected = exact_delta * EXT_INPUT_OHMS / resistance;
    for dt in [0.2e-6, 0.1e-6, 0.05e-6] {
        let mut state = ExtState::default();
        let derivative = |s: ExtState| {
            let p = ext_point(s, source, amount).unwrap();
            [p.buffer_volts_per_second, p.coupling_volts_per_second]
        };
        for _ in 0..(seconds / dt).round() as usize {
            let y = [state.buffer_volts, state.coupling_volts];
            let a = derivative(state);
            let b = derivative(ExtState {
                buffer_volts: y[0] + dt * a[0] * 0.5,
                coupling_volts: y[1] + dt * a[1] * 0.5,
            });
            let c = derivative(ExtState {
                buffer_volts: y[0] + dt * b[0] * 0.5,
                coupling_volts: y[1] + dt * b[1] * 0.5,
            });
            let d = derivative(ExtState {
                buffer_volts: y[0] + dt * c[0],
                coupling_volts: y[1] + dt * c[1],
            });
            state = ExtState {
                buffer_volts: y[0] + dt * (a[0] + 2.0 * b[0] + 2.0 * c[0] + d[0]) / 6.0,
                coupling_volts: y[1] + dt * (a[1] + 2.0 * b[1] + 2.0 * c[1] + d[1]) / 6.0,
            };
        }
        let actual = ext_voltage(state, amount);
        println!("step {dt:e} s: actual {actual:.12} V, analytic {expected:.12} V");
        assert!((actual - expected).abs() < 1e-7);
    }
}
