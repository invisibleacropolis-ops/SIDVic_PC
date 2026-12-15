//! Phase 3 verification: continuous analytic fantasy op-amps, exact per-branch
//! nonlinear KCL, continuous live Vdd without stepped tables, and I_dd accounting.

use sidv_core::circuit::Circuit;
use sidv_core::{
    ChipConfig, ChipModel, FantasyOpAmp, FilterModel, Sid, SupplyStatus, table_builds,
};

#[test]
fn fantasy_opamp_exact_kcl_across_wide_supply_sweeps() {
    let k_mos = 20e-6; // representative NMOS transconductance scale, A/V^2
    for step in 0..=24 {
        let vdd_6581 = 6.0 + step as f64 * 0.5;
        let op6 = FantasyOpAmp::for_6581(vdd_6581, 1.31);
        let (vo_mid, slope_mid) = op6.evaluate(op6.v_mid);
        assert!(
            (vo_mid - op6.v_mid).abs() < 1e-13,
            "6581 vdd={vdd_6581}: vo(v_mid)={vo_mid} != v_mid={}",
            op6.v_mid
        );
        assert!(
            (slope_mid + op6.gain).abs() < 1e-10,
            "6581 vdd={vdd_6581}: slope={slope_mid} vs -gain={}",
            -op6.gain
        );

        // Integrator reverse_node exactness across full capacitor swing.
        for vc in [-4.0, -1.5, 0.0, 1.5, 4.0] {
            let (vx, vo) = op6.reverse_node(vc, op6.v_mid);
            let (vo_check, _) = op6.evaluate(vx);
            assert!((vo - vo_check).abs() < 1e-12);
            assert!((vx - vo_check - vc).abs() < 1e-12);
        }

        // Per-branch KCL residual <= 1e-12 A across 1..=6 branches.
        let inputs = [2.5, 4.1, 5.9, 7.2, 3.3, 6.4];
        let weights = [1.0, 1.0, 1.0, 1.0, 1.25, 1.25];
        for n in 1..=6 {
            let (vx, vo) = op6.solve_branches(&inputs[..n], &weights[..n], op6.v_mid);
            let res = op6.stage_kcl_residual(&inputs[..n], &weights[..n], vx, vo, k_mos);
            assert!(
                res.abs() <= 1e-12,
                "6581 vdd={vdd_6581} n={n}: KCL residual {res:e} A"
            );
        }

        let vdd_8580 = 5.0 + step as f64 * 0.35;
        let op8 = FantasyOpAmp::for_8580(vdd_8580, 0.80, 4.7975);
        let (vo8_mid, slope8_mid) = op8.evaluate(op8.v_mid);
        assert!((vo8_mid - op8.v_mid).abs() < 1e-13);
        assert!((slope8_mid + op8.gain).abs() < 1e-9);
        for n in 1..=6 {
            let (vx, vo) = op8.solve_branches(&inputs[..n], &weights[..n], op8.v_mid);
            let res = op8.stage_kcl_residual(&inputs[..n], &weights[..n], vx, vo, 100e-6);
            assert!(
                res.abs() <= 1e-12,
                "8580 vdd={vdd_8580} n={n}: KCL residual {res:e} A"
            );
        }
    }
}

#[test]
fn per_branch_nonlinear_kcl_captures_opposite_phase_intermodulation() {
    let op = FantasyOpAmp::for_6581(12.18, 1.31);
    let v0 = op.v_mid;
    let amp = 1.4;
    // Two idle voices at mean v0 vs two opposite-phase voices at v0 + amp and v0 - amp.
    // Their arithmetic mean is identical (v0), so an averaged-input LUT gives the
    // exact same output, whereas real per-branch NMOS square-law KCL shifts the
    // operating point because (Vddt-(v0+A))^2 + (Vddt-(v0-A))^2 = 2(Vddt-v0)^2 + 2A^2.
    let (_, vo_avg) = op.solve_branches(&[v0, v0], &[1.0, 1.0], v0);
    let (_, vo_opp) = op.solve_branches(&[v0 + amp, v0 - amp], &[1.0, 1.0], v0);
    let shift = (vo_opp - vo_avg).abs();
    assert!(
        shift > 0.05,
        "opposite-phase branches must produce real quadratic KCL shift (got {shift} V)"
    );
}

#[test]
fn continuous_live_vdd_applies_instantly_without_vdd_steps_or_table_builds() {
    for (model, base_vdd, sweep_start) in [
        (ChipModel::Mos6581, 12.18, 8.0),
        (ChipModel::Mos8580, 9.09, 6.0),
    ] {
        let mut cfg = ChipConfig::new(model);
        cfg.filter_model = FilterModel::Ekv;
        cfg.circuit = Circuit::FANTASY;
        let mut sid = Sid::from_chip_config(&cfg);
        // Active voice routed through lowpass filter.
        sid.write(0x00, 0x00);
        sid.write(0x01, 0x10);
        sid.write(0x05, 0x00);
        sid.write(0x06, 0xf0);
        sid.write(0x04, 0x21); // saw + gate
        sid.write(0x15, 0x00);
        sid.write(0x16, 0x40);
        sid.write(0x17, 0x81); // res=8, voice 1 filtered
        sid.write(0x18, 0x1f); // LP + vol=15
        for _ in 0..4000 {
            sid.clock();
        }

        // Fantasy op-amp mode is continuously prepared with ZERO VddSteps bank!
        let state = sid.supply_state();
        assert!(state.prepared, "{model:?}: fantasy mode must be prepared without VddSteps");
        assert!(sid.has_vdd_steps_for(&cfg));

        let builds_before = table_builds();
        let mut prev_vdd = base_vdd;
        let mut max_step_jump = 0.0f64;
        let mut prev_out = sid.output_volts();
        for i in 0..100 {
            let target = sweep_start + i as f64 * 0.04;
            let status = sid.set_live_vdd(target);
            assert_eq!(
                status,
                SupplyStatus::Applied,
                "{model:?}: target {target} V must apply immediately"
            );
            let applied = sid.supply_state().applied_volts.unwrap();
            assert!(
                (applied - target).abs() < 1e-12,
                "{model:?}: expected exact continuous {target} V, got {applied} V"
            );
            assert!(
                (applied - prev_vdd).abs() > 0.01 || i == 0,
                "supply must move smoothly without 0.5 V quantization"
            );
            prev_vdd = applied;
            for _ in 0..200 {
                sid.clock();
            }
            let out = sid.output_volts();
            assert!(out.is_finite());
            if i > 0 {
                max_step_jump = max_step_jump.max((out - prev_out).abs());
            }
            prev_out = out;
        }
        assert_eq!(
            table_builds(),
            builds_before,
            "{model:?}: continuous live Vdd sweep must trigger zero table builds"
        );
        assert!(max_step_jump < 1.5, "{model:?}: smooth continuous sweep jump={max_step_jump}");

        // Out-of-range check still rejects cleanly.
        assert_eq!(sid.set_live_vdd(1.0), SupplyStatus::OutOfRange);
        assert_eq!(sid.set_live_vdd(f64::NAN), SupplyStatus::InvalidRequest);
    }
}

#[test]
fn fantasy_filter_opamp_constraint_and_supply_current_stay_physical() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.filter_model = FilterModel::Ekv;
        cfg.circuit = Circuit::FANTASY;
        cfg.circuit.res_drive = 0.35;
        cfg.circuit.ext_feedback = 0.25;
        let mut sid = Sid::from_chip_config(&cfg);
        sid.write(0x01, 0x18);
        sid.write(0x05, 0x00);
        sid.write(0x06, 0xf0);
        sid.write(0x04, 0x21);
        sid.write(0x08, 0x24);
        sid.write(0x0c, 0x00);
        sid.write(0x0d, 0xf0);
        sid.write(0x0b, 0x11);
        sid.write(0x16, 0x50);
        sid.write(0x17, 0xa3); // res=10, voices 1+2 filtered
        sid.write(0x18, 0x1f);
        for _ in 0..8000 {
            sid.clock();
        }
        let probe = sid.probe().physical_filter.expect("physical filter probe");
        for (idx, r) in probe.opamp_constraint_residual_volts.iter().enumerate() {
            assert!(
                r.abs() <= 1e-12,
                "{model:?} integrator {idx} constraint residual {r:e} V"
            );
        }
        let i_dd = sid.supply_current_amps();
        assert!(
            i_dd.is_finite() && i_dd > 5e-3 && i_dd < 0.25,
            "{model:?}: realistic analog I_dd expected, got {i_dd} A"
        );
    }
}
