//! The actual live physical filter/module, not a substituted signal generator.
use sidv_core::{CheckedConfig, ChipConfig, ChipModel, PreparedConfig, Sid};

fn chip(model: ChipModel) -> Sid {
    let mut cfg = ChipConfig::new(model);
    cfg.clock_freq = 1_000_000;
    cfg.circuit.res_drive = 0.6;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [(21, 0), (22, 64), (23, 0xf8), (24, 0x2f)] {
        sid.write(r, v);
    }
    sid.set_ext_in_volts(0.05);
    sid.clock_delta(128);
    sid.set_ext_in_volts(0.0);
    sid.clock_delta(512);
    sid
}

#[test]
fn real_module_switch_control_and_reset_obey_physical_charge_rules() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = chip(model);
        let active = sid.probe().resonance.unwrap();
        assert!(active.coupling_volts.abs() + active.output_volts.abs() > 1e-9);
        sid.set_live_res_drive(0.0);
        let disconnected = sid.probe().resonance.unwrap();
        assert_eq!(disconnected.coupling_coulombs, active.coupling_coulombs);
        assert_eq!(disconnected.output_coulombs, active.output_coulombs);
        assert_eq!(disconnected.injection_amps, 0.0);
        sid.clock_delta(1000);
        let held = sid.probe().resonance.unwrap();
        assert_eq!(held.coupling_coulombs, active.coupling_coulombs);
        assert_eq!(held.output_coulombs, active.output_coulombs);
        sid.set_live_res_drive(0.6);
        let connected = sid.probe().resonance.unwrap();
        assert_eq!(connected.coupling_coulombs, held.coupling_coulombs);
        assert_eq!(connected.output_coulombs, held.output_coulombs);
        sid.reset();
        let reset = sid.probe().resonance.unwrap();
        assert_eq!(reset.coupling_coulombs, 0.0);
        assert_eq!(reset.output_coulombs, 0.0);
        assert_eq!(reset.amount, 0.6);
    }
}

#[test]
fn actual_component_handover_preserves_module_charge_and_does_no_resource_work() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = chip(model);
        let before = sid.probe();
        let mut cfg = *sid.chip_config();
        match model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.cap *= 1.25,
            ChipModel::Mos8580 => cfg.circuit.mos8580.cap *= 1.25,
        }
        let mut prepared = PreparedConfig::build(CheckedConfig::new(cfg).unwrap(), 51);
        let resources = sidv_core::resource_activity();
        sid.apply_prepared(&mut prepared);
        assert_eq!(sidv_core::resource_activity(), resources);
        let after = sid.probe();
        let a = before.resonance.unwrap();
        let b = after.resonance.unwrap();
        assert_eq!(a.coupling_coulombs, b.coupling_coulombs);
        assert_eq!(a.output_coulombs, b.output_coulombs);
        assert_eq!(a.amount, b.amount);
        assert_eq!(before.cycle, after.cycle);
        for i in 0..2 {
            assert!(
                (before.physical_filter.unwrap().charge_coulombs[i]
                    - after.physical_filter.unwrap().charge_coulombs[i])
                    .abs()
                    < 1e-19
            );
        }
    }
}

#[test]
fn current_cell_extrapolates_finite_voltages_without_a_normalized_limiter() {
    for source in [-1e300, -1e12, -100.0, -21.0, 21.0, 100.0, 1e12, 1e300] {
        for control in [0.0, 0.1, 1.0] {
            let point = sidv_core::feedback::current_cell(source, control).unwrap();
            assert!(point.differential_volts.is_finite() && point.source_amps.is_finite());
            assert!(point.output_amps.abs() <= sidv_core::feedback::MAX_BIAS_AMPS * control);
        }
    }
    let point = sidv_core::feedback::resonance_point(
        sidv_core::feedback::ResonanceState {
            coupling_volts: 0.0,
            output_volts: 13.0,
        },
        0.0,
        0.6,
        10_000.0,
    )
    .unwrap();
    assert_eq!(
        point.compliance_margin_volts, -1.0,
        "explicit context margin, no silent clipping"
    );
}

#[test]
fn physical_feedback_output_domain_is_invariant_for_bounded_capacitor_port() {
    use sidv_core::feedback::{
        INJECTION_6581_OHMS, INJECTION_8580_OHMS, OUTPUT_COMPLIANCE_VOLTS, ResonanceState,
        resonance_point,
    };
    for resistance in [INJECTION_6581_OHMS, INJECTION_8580_OHMS] {
        for amount in [0.0001, 0.1, 1.0] {
            for port in [-12.0, 0.0, 12.0] {
                for coupling in [-20.0, 0.0, 20.0] {
                    for rail in [-OUTPUT_COMPLIANCE_VOLTS, OUTPUT_COMPLIANCE_VOLTS] {
                        let point = resonance_point(
                            ResonanceState {
                                coupling_volts: coupling,
                                output_volts: rail,
                            },
                            port,
                            amount,
                            resistance,
                        )
                        .unwrap();
                        assert!(
                            rail * point.output_volts_per_second < 0.0,
                            "output derivative must point into the compliant interval"
                        );
                    }
                }
            }
        }
    }
}
