//! Actual admission, circuit evolution, supply banks and prepared handovers.
use sidv_core::{
    CheckedConfig, ChipConfig, ChipModel, PreparedConfig, SamplingMethod, Sid, SolverStatus,
    SupplyStatus, VddSteps,
};

fn config(model: ChipModel) -> ChipConfig {
    let mut cfg = ChipConfig::new(model);
    cfg.sampling_method = SamplingMethod::Resample;
    cfg
}

#[test]
fn expensive_valid_circuits_are_rejected_before_resource_work() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = config(model);
        match model {
            ChipModel::Mos6581 => {
                cfg.circuit.mos6581.cap = 10e-12;
                cfg.circuit.mos6581.cap2 = 10e-12;
            }
            ChipModel::Mos8580 => {
                cfg.circuit.mos8580.cap = 0.22e-9;
                cfg.circuit.mos8580.cap2 = 0.22e-9;
            }
        }
        let before = sidv_core::resource_activity();
        assert_eq!(
            CheckedConfig::new(cfg).unwrap_err().field,
            "live analog solver capacity"
        );
        // Larger developer-capture envelope is explicit; these physical values
        // have not been declared invalid or silently replaced by larger caps.
        CheckedConfig::validate_render(&cfg).unwrap();
        cfg.circuit.mos6581.ucox = 0.01;
        cfg.circuit.mos8580.ucox = 0.01;
        assert_eq!(
            CheckedConfig::validate_render(&cfg).unwrap_err().field,
            "capture analog solver capacity"
        );
        assert_eq!(sidv_core::resource_activity(), before);
    }
}

#[test]
fn rejected_live_ranges_hold_actual_circuit_and_do_no_resource_work() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = Sid::from_chip_config(&config(model));
        sid.write(23, 8);
        sid.write(24, 31);
        sid.set_ext_in_volts(0.1);
        sid.clock_delta(100);
        sid.set_live_filter_range(1.0);
        let mut control = sid.clone();
        let before = sid.probe();
        let work = sidv_core::resource_activity();
        sid.set_live_filter_range(20.0);
        assert_eq!(sid.solver_state().status, SolverStatus::CapacityExceeded);
        assert_eq!(sid.solver_state().requested_range_octaves, 20.0);
        assert_eq!(sid.solver_state().applied_range_octaves, 1.0);
        assert_eq!(sid.probe().physical_filter, before.physical_filter);
        sid.set_live_filter_range(f64::NAN);
        assert_eq!(sid.solver_state().status, SolverStatus::InvalidRequest);
        sid.set_live_clock(f64::NAN);
        assert_eq!(sid.live_clock(), control.live_clock());
        sid.clock_delta(100);
        control.clock_delta(100);
        assert_eq!(sid.probe().physical_filter, control.probe().physical_filter);
        assert_eq!(sid.output_volts(), control.output_volts());
        assert_eq!(sidv_core::resource_activity(), work);
    }
}

#[test]
fn slow_clock_tiny_caps_use_more_than_eight_steps_without_a_cap_floor() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = config(model);
        cfg.circuit.clock_bend = 1.0 / 128.0;
        match model {
            ChipModel::Mos6581 => {
                cfg.circuit.mos6581.cap = 100e-12;
                cfg.circuit.mos6581.cap2 = 150e-12;
            }
            ChipModel::Mos8580 => {
                cfg.circuit.mos8580.cap = 2e-9;
                cfg.circuit.mos8580.cap2 = 3e-9;
            }
        }
        CheckedConfig::new(cfg).unwrap();
        let mut sid = Sid::from_chip_config(&cfg);
        sid.write(23, 8);
        sid.write(24, 31);
        sid.set_ext_in_volts(0.02);
        sid.clock_delta(8);
        let p = sid.probe().physical_filter.unwrap();
        assert!(1.0 / (f64::from(cfg.clock_freq) * cfg.circuit.clock_bend * p.step_seconds) > 8.0);
        for i in 0..2 {
            assert!(
                (p.applied_capacitance_farads[i] / p.requested_capacitance_farads[i] - 1.0).abs()
                    < 1e-12
            );
            assert!(p.charge_coulombs[i].is_finite());
        }
        assert_eq!(p.numerical_domain_limits, 0);
    }
}

#[test]
fn supply_and_component_handover_readmit_the_retained_range() {
    let cfg = config(ChipModel::Mos6581);
    let mut sid = Sid::from_chip_config(&cfg);
    let bank = VddSteps::prepare(&cfg, 13.0, 13.0);
    sid.set_vdd_steps(bank);
    sid.set_live_filter_range(2.9);
    assert_eq!(sid.solver_state().status, SolverStatus::Applied);
    let before = sid.probe().physical_filter.unwrap();
    let work = sidv_core::resource_activity();
    assert_eq!(sid.set_live_vdd(13.0), SupplyStatus::CapacityExceeded);
    assert_eq!(
        sid.supply_state().applied_volts,
        Some(cfg.circuit.mos6581.vdd)
    );
    assert_eq!(sid.probe().physical_filter.unwrap(), before);
    assert_eq!(sidv_core::resource_activity(), work);

    let mut smaller = cfg;
    smaller.circuit.mos6581.cap *= 0.5;
    let mut next = PreparedConfig::build(CheckedConfig::new(smaller).unwrap(), 42);
    sid.apply_prepared(&mut next);
    assert_eq!(sid.solver_state().status, SolverStatus::CapacityExceeded);
    assert_eq!(sid.solver_state().applied_range_octaves, 0.0);
    let after = sid.probe().physical_filter.unwrap();
    for i in 0..2 {
        assert!((after.charge_coulombs[i] - before.charge_coulombs[i]).abs() < 1e-19);
    }
}
