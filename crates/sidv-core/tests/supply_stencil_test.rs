//! Real prepared supply-bank interpolation resource selection.
use sidv_core::{ChipConfig, ChipModel, VddSteps};

fn stock(cfg: &ChipConfig) -> f64 {
    match cfg.model {
        ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
        ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
    }
}
fn set_base(cfg: &mut ChipConfig, value: f64) {
    match cfg.model {
        ChipModel::Mos6581 => cfg.circuit.mos6581.vdd = value,
        ChipModel::Mos8580 => cfg.circuit.mos8580.vdd = value,
    }
}
fn check_polynomials(bank: &VddSteps, voltage: f64) {
    let plan = bank.interpolation_plan(voltage).unwrap();
    assert!(plan.indices.iter().all(|&i| i < bank.voltage_count()));
    let sum = plan.weights.iter().sum::<f64>();
    let first = (0..3)
        .map(|i| plan.weights[i] * plan.voltages[i])
        .sum::<f64>();
    let second = (0..3)
        .map(|i| plan.weights[i] * plan.voltages[i] * plan.voltages[i])
        .sum::<f64>();
    assert!((sum - 1.0).abs() < 1e-12);
    assert!((first - voltage).abs() < 1e-10);
    assert!((second - voltage * voltage).abs() < 1e-9);
}
#[test]
fn real_live_banks_select_grid_stencils_around_extra_base_and_edges() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        let base = stock(&cfg);
        set_base(&mut cfg, base + 0.2);
        let bank = VddSteps::prepare_live(&cfg);
        assert_eq!(bank.voltage_count(), 26);
        for offset in [
            -6.0, -5.875, -5.5, -0.5, -0.25, 0.0, 0.125, 0.2, 0.25, 0.5, 5.5, 5.875, 6.0,
        ] {
            let v = base + offset;
            check_polynomials(&bank, v);
            let plan = bank.interpolation_plan(v).unwrap();
            assert!((plan.voltages[1] - plan.voltages[0] - 0.5).abs() < 1e-9);
            assert!((plan.voltages[2] - plan.voltages[1] - 0.5).abs() < 1e-9);
        }
        assert!(bank.interpolation_plan(base - 6.1).is_none());
        assert!(bank.interpolation_plan(base + 6.1).is_none());
        assert!(bank.interpolation_plan(f64::NAN).is_none());
        // A base outside the bank is available exactly, not across its gap.
        set_base(&mut cfg, base + 8.0);
        let isolated = VddSteps::prepare_live(&cfg);
        let p = isolated.interpolation_plan(base + 8.0).unwrap();
        assert_eq!(p.indices, [p.indices[0]; 3]);
        assert_eq!(p.weights, [0.0, 1.0, 0.0]);
        assert!(isolated.interpolation_plan(base + 7.9).is_none());
    }
}
