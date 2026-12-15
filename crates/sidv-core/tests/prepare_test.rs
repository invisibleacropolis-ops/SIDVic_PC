//! Owned prepared resources avoid callback cache lookup as well as construction.

use sidv_core::circuit::{Circuit6581, Circuit8580};
use sidv_core::{
    CheckedConfig, ChipConfig, ChipModel, PreparedConfig, Sid, prepare_tables, resource_activity,
};

#[test]
fn prepared_configs_build_nothing_when_applied() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let stock = ChipConfig::new(model);
        let mut sid = Sid::from_chip_config(&stock);

        let mut modded = stock;
        modded.circuit.mos6581 = Circuit6581 {
            cap: 330e-12,
            vdd: 12.6,
            ..Circuit6581::STOCK
        };
        modded.circuit.mos8580 = Circuit8580 {
            vdd: 9.5,
            ..Circuit8580::STOCK
        };
        modded.filter_curve = 0.7;
        modded.filter_bias = 0.3;

        prepare_tables(&modded);
        let mut payload = PreparedConfig::build(CheckedConfig::new(modded).unwrap(), 1);
        let built = resource_activity();
        sid.apply_prepared(&mut payload);
        assert_eq!(
            resource_activity(),
            built,
            "{model:?}: apply_config built tables after prepare_tables"
        );

        // Preparing again is free.
        let built = resource_activity().builds;
        prepare_tables(&modded);
        assert_eq!(
            resource_activity().builds,
            built,
            "{model:?}: second prepare rebuilt"
        );
    }
}

#[test]
fn prepared_model_switch_builds_nothing() {
    let mut sid = Sid::from_chip_config(&ChipConfig::new(ChipModel::Mos6581));
    for model in [ChipModel::Mos8580, ChipModel::Mos6581] {
        let mut to = ChipConfig::new(model);
        to.circuit.mos6581 = Circuit6581 {
            cap: 1000e-12,
            ..Circuit6581::STOCK
        };
        to.circuit.mos8580 = Circuit8580 {
            cap: 33e-9,
            ..Circuit8580::STOCK
        };
        to.filter_curve = 0.65;
        to.filter_bias = 0.35;
        prepare_tables(&to);
        let mut payload = PreparedConfig::build(CheckedConfig::new(to).unwrap(), 1);
        let built = resource_activity();
        sid.apply_prepared(&mut payload);
        assert_eq!(
            resource_activity(),
            built,
            "switch to {model:?} built tables after prepare_tables"
        );
    }
}
